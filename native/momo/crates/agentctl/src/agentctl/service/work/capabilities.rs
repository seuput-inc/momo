//! Session-local capability metadata. Prompt construction must never start a server.
pub use crate::agent::user_mcp::{Capability, CapabilityKind, CapabilityStatus};
use crate::agent::{
    ApprovalMode, BackendId, SessionSpec, bot_guard,
    user_mcp::{UserMcp, UserMcpSkip, UserMcpSource, UserMcpTransport, discover_mcp_tools},
};
use crate::agentctl::service::work::{AgentControl, ControlTab, bot_memory::key_words};
use crate::agentctl::service::{a2ui, desktop, host::HostState, types::Tool};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    sync::LazyLock,
};

static TOOLS: LazyLock<Vec<Capability>> = LazyLock::new(|| {
    let schemas = desktop::host_tools(true);
    Tool::ALL
        .into_iter()
        .map(|tool| {
            let name = tool.name();
            let when = if tool == Tool::A2ui {
                Capability::summary(&a2ui::a2ui_tool_schema().description)
            } else {
                let row = schemas
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|row| row["name"] == name)
                    .expect("control tool schema");
                Capability::summary(row["description"].as_str().expect("tool description"))
            };
            Capability {
                kind: CapabilityKind::MomoTool,
                name: name.into(),
                when,
                status: CapabilityStatus::Ready,
                call_hint: name.into(),
                read_only: tool.read_only(),
            }
        })
        .collect()
});

fn sort_key(entry: &Capability) -> (u8, &str, &str, &str) {
    let (kind, server) = match &entry.kind {
        CapabilityKind::Skill => (0, ""),
        CapabilityKind::MomoTool => (1, ""),
        CapabilityKind::Mcp { server } => (2, server.as_str()),
    };
    (kind, server, &entry.name, &entry.call_hint)
}

// Requests commonly attach Korean particles to English identifiers.
pub(super) const PARTICLES: &[&str] = &[
    "에서", "으로", "도", "만", "까지", "부터", "을", "를", "이", "가", "과", "와", "로", "의",
    "에", "은", "는",
];

pub(in crate::agentctl::service) fn identifier(token: &str) -> &str {
    if token.is_ascii() {
        return token;
    }
    PARTICLES
        .iter()
        .find_map(|p| {
            token
                .strip_suffix(p)
                .filter(|stem| !stem.is_empty() && stem.is_ascii())
        })
        .unwrap_or(token)
}

pub(super) fn terms(text: &str) -> BTreeSet<String> {
    let mut words = key_words(&text.replace(['-', '_'], " "));
    words = words
        .into_iter()
        .map(|w| {
            if w.is_ascii() {
                w
            } else {
                identifier(&w).to_owned()
            }
        })
        .collect();
    // Keep Korean metadata searchable and bridge common requests to English descriptions.
    for (prefix, term) in [
        ("스트림", "stream"),
        ("복구", "recovery"),
        ("셸", "shell"),
        ("쉘", "shell"),
        ("연결", "connect"),
        ("서버", "server"),
        ("스킬", "skill"),
        ("관리", "manage"),
        ("설치", "install"),
        ("세션", "session"),
        ("검색", "search"),
        ("목록", "list"),
        ("이미지", "image"),
        ("그림", "image"),
        ("사진", "image"),
        ("일러스트", "image"),
        ("효과음", "sound"),
        ("배경음", "sound"),
        ("소리", "sound"),
        ("사운드", "sound"),
        ("오디오", "sound"),
        ("음악", "sound"),
        ("음성", "sound"),
        ("안드로이드", "android"),
        ("에뮬레이터", "emulator"),
        ("시뮬레이터", "simulator"),
    ] {
        if words.iter().any(|w| w.starts_with(prefix)) {
            words.insert(term.into());
        }
    }
    words
}

#[derive(Default)]
pub(super) struct Frequencies<'a> {
    docs: usize,
    counts: BTreeMap<&'a str, usize>,
}

impl<'a> Frequencies<'a> {
    pub(super) fn add(&mut self, keys: impl Iterator<Item = &'a String>) {
        self.docs += 1;
        for word in keys {
            *self.counts.entry(word).or_default() += 1;
        }
    }

    pub(super) fn idf(&self, word: &str) -> f64 {
        let count = self.counts.get(word).copied().unwrap_or_default();
        ((self.docs as f64 + 1.) / (count as f64 + 0.5)).ln()
    }
}

/// Rank metadata only. An empty query returns the stable L0 order.
pub fn rank(entries: &[Capability], query: &str) -> Vec<Capability> {
    let query = query.trim().to_lowercase();
    let wanted = terms(&query);
    let docs: Vec<_> = entries
        .iter()
        .map(|cap| terms(&format!("{} {}", cap.name, cap.when)))
        .collect();
    let mut freq = Frequencies::default();
    for doc in &docs {
        freq.add(doc.iter());
    }
    let mut scores: Vec<_> = entries
        .iter()
        .zip(&docs)
        .filter_map(|(cap, doc)| {
            let name = cap.name.to_lowercase();
            let score = if query.is_empty() {
                0.
            } else if name == query {
                1000.
            } else if name.contains(&query) {
                100.
            } else {
                doc.intersection(&wanted)
                    .map(|word| freq.idf(word))
                    .sum::<f64>()
            };
            (query.is_empty() || score > 0.).then_some((score, cap))
        })
        .collect();
    scores.sort_by(|(ls, l), (rs, r)| rs.total_cmp(ls).then_with(|| sort_key(l).cmp(&sort_key(r))));
    scores.into_iter().map(|(_, cap)| cap.clone()).collect()
}

// get_settings reports the live lane's policy, including internal read-only
// overrides. A missing reply must not authorize a project command.
pub(in crate::agentctl::service) async fn approval(
    control: &AgentControl,
    target: &ControlTab,
) -> ApprovalMode {
    if target.backend.is_none_or(|id| id == BackendId::Omp) {
        return ApprovalMode::Ask;
    }
    live_approval(control, target).await
}

async fn live_approval(control: &AgentControl, target: &ControlTab) -> ApprovalMode {
    if !current(&control.host.state(), target) || control.turn_scope_of(target).is_some() {
        return ApprovalMode::ReadOnly;
    }
    control
        .state_data(
            target,
            serde_json::json!({
                "type":"get_settings","paths":["tools.approvalMode"]
            }),
        )
        .await
        .and_then(|v| ApprovalMode::from_open_param(v["values"]["tools.approvalMode"].as_str()?))
        .unwrap_or(ApprovalMode::ReadOnly)
}

// Check again after any async boundary. A replacement in the same tab must
// never inherit a permission read from the previous session.
pub(in crate::agentctl::service) fn current(state: &HostState, target: &ControlTab) -> bool {
    state.enabled
        && target.device.is_none()
        && !target.viewing
        && !state.outside_callers.contains_key(&target.tab_id)
        && state.tabs.iter().any(|tab| {
            tab.tab_id == target.tab_id
                && tab.cwd == target.cwd
                && tab.device.is_none()
                && !tab.viewing
                && tab.session_path == target.session_path
                && tab.backend == target.backend
                && tab.lane_tab == target.lane_tab
        })
}

// Match the Settings editor (core/pool/desktop_gui/mcp/config.rs). The
// backend supplies its own wire alias when a tool name needs narrower syntax.
fn valid_server(name: &str) -> bool {
    !name.is_empty()
        && !name.eq_ignore_ascii_case("momo")
        && !matches!(
            name,
            "__proto__" | "constructor" | "prototype" | "momo-memory" | "agent-desktop"
        )
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || "_.:-".contains(c))
}

// Even a skipped entry can contain a URL, query string or credential in
// its key. Mask it before it reaches the searchable metadata or a warning.
fn mask_invalid_keys(mcp: &mut UserMcp) {
    mcp.retain(|server| valid_server(&server.name));
    for (name, reason) in &mut mcp.skipped {
        if !valid_server(name) {
            *name = "<invalid-mcp>".into();
            *reason = UserMcpSkip::Invalid;
        }
    }
}

pub(super) fn source(
    control: &AgentControl,
    target: &ControlTab,
) -> (UserMcpSource, Option<String>) {
    let bot = control.bot_of_folder(&target.cwd);
    (
        UserMcpSource {
            root: control.momo_home.join(".momo"),
            allowed: bot.as_ref().and_then(|b| b.host_mcp.clone()),
        },
        bot.map(|b| b.id),
    )
}

enum Purpose {
    Session,
    ToolsList,
}

fn projection(
    source: &UserMcpSource,
    target: &ControlTab,
    mode: ApprovalMode,
    purpose: Purpose,
) -> UserMcp {
    let backend = target.backend.unwrap_or(BackendId::Omp);
    // DirectMcp::list only considers project definitions in Full Access,
    // even for CLI backends that normally include them in session metadata.
    // The store resolves <cwd>/.momo/mcp.json before the user file. Point
    // both at the same user file for a user-only lookup. The server's actual
    // working directory stays on SessionSpec.
    let cwd = match purpose {
        Purpose::ToolsList if mode == ApprovalMode::ReadOnly => return UserMcp::default(),
        Purpose::ToolsList if mode != ApprovalMode::FullAccess => {
            let Some(home) = source.root.parent() else {
                return UserMcp::default();
            };
            home
        }
        _ => std::path::Path::new(&target.cwd),
    };
    let now = crate::clock::wall_ms() as i64;
    let mut mcp = if backend == BackendId::Omp {
        // Stock receives the store through the bridge, not a provider CLI transport.
        UserMcp::load(source, cwd, now)
    } else {
        source.for_backend(cwd, backend, mode, now)
    };
    mask_invalid_keys(&mut mcp);
    mcp
}

pub(super) fn servers(
    source: &UserMcpSource,
    target: &ControlTab,
    mode: ApprovalMode,
) -> Vec<Capability> {
    projection(source, target, mode, Purpose::Session)
        .server_capabilities(target.backend.unwrap_or(BackendId::Omp))
}

// Capture status and resolved transport identity from the same read. A project
// can override a user server or another project's server of the same name.
pub(super) fn binding_servers(
    source: &UserMcpSource,
    target: &ControlTab,
    mode: ApprovalMode,
) -> (Vec<Capability>, BTreeMap<String, String>) {
    let mut mcp = projection(source, target, mode, Purpose::Session);
    // Match McpClient::connect: stdio resolves relative executables and
    // arguments in the server's effective working directory. Resolve this
    // only on the private fingerprint input, never in the launch configuration.
    let root = std::path::Path::new(&target.cwd);
    for server in &mut mcp.servers {
        if let UserMcpTransport::Stdio { cwd, .. } = &mut server.transport {
            let effective = cwd
                .as_ref()
                .map_or_else(|| root.to_owned(), |dir| root.join(dir));
            *cwd = Some(effective.to_string_lossy().into_owned());
        }
    }
    (
        mcp.server_capabilities(target.backend.unwrap_or(BackendId::Omp)),
        mcp.server_fingerprints(),
    )
}

pub(super) fn inventory(
    skills: impl Iterator<Item = Capability>,
    servers: Vec<Capability>,
) -> Vec<Capability> {
    let mut entries: Vec<_> = skills.chain(TOOLS.iter().cloned()).chain(servers).collect();
    entries.sort_by(|a, b| sort_key(a).cmp(&sort_key(b)));
    entries
}

/// Snapshot of the metadata visible to a local session.
pub struct Capabilities(pub Vec<Capability>);

struct Discovered {
    bot: Option<String>,
    admitted: BTreeMap<String, String>,
    tools: Vec<Capability>,
}

// The temporary lookup carries an explicit server list instead of a bot
// coordinator flag. Preserve the coordinator's writer restriction here.
fn bot_tool_visible(tool: &Capability, backend: BackendId) -> bool {
    let CapabilityKind::Mcp { server } = &tool.kind else {
        return false;
    };
    // CLI hints carry the original MCP name even for a shortened wire alias.
    if let Some(original) = tool
        .call_hint
        .strip_prefix("Use ")
        .and_then(|s| s.strip_suffix(&format!(" on {server} via {backend}")))
    {
        return !bot_guard::file_writer_name(original);
    }
    // DirectMcp::list appends a 12-hex digest to normalized names. Writer
    // suffixes survive normalization but can be lost past the 51-byte cut.
    let name = &tool.name;
    if let Some((stem, digest)) = name.rsplit_once('_')
        && digest.len() == 12
        && digest.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return stem.len() < 51 && !bot_guard::file_writer_name(stem);
    }
    !bot_guard::file_writer_name(name)
}

impl AgentControl {
    /// Metadata only. Prompt construction never starts MCP processes.
    pub async fn capabilities(&self, caller: &ControlTab) -> Capabilities {
        self.session_capabilities(caller, None).await
    }

    // Only explicit searches enter discovery. Never hold bot_moves across
    // a server request: the owner must be able to revoke access while it runs.
    async fn discover_user_tools(&self, caller: &ControlTab) -> Option<Discovered> {
        let backend = caller.backend?;
        if !caller.status.is_up() || caller.hidden {
            return None;
        }
        // Even an empty projection must invalidate previously admitted names.
        let mode = live_approval(self, caller).await;
        let control = self.clone();
        let target = caller.clone();
        let (spec, bot, admitted) = tokio::task::spawn_blocking(move || {
            let _lifecycle = control.bot_moves.blocking_read();
            if !current(&control.host.state(), &target) || control.turn_scope_of(&target).is_some()
            {
                return None;
            }
            let (mut source, bot) = source(&control, &target);
            let admitted =
                projection(&source, &target, mode, Purpose::ToolsList).server_fingerprints();
            // Projection already applied the live bot allowlist and removed
            // unsafe keys. Pin that intersection, even for an unrestricted bot.
            source.allowed = Some(admitted.keys().cloned().collect());
            let mut spec = SessionSpec::new(
                target.session_path.as_ref().unwrap_or(&target.tab_id),
                &target.cwd,
            );
            spec.hosted = true;
            // UserMcpSource::hosted would replace the intersection with the
            // bot's full host scope. Retain bot identity outside this spec.
            spec.bot_coordinator = false;
            spec.backend = Some(backend);
            spec.approval_mode = mode;
            spec.user_mcp = Some(source);
            Some((spec, bot, admitted))
        })
        .await
        .ok()??;
        let mut tools = discover_mcp_tools(&spec, backend).await;
        if bot.is_some() {
            tools.retain(|tool| bot_tool_visible(tool, backend));
        }
        Some(Discovered {
            bot,
            admitted,
            tools,
        })
    }

    // Rebuild the visible server rows under the current lane policy, then
    // intersect the discovered tools with the new projection before ranking.
    async fn session_capabilities(
        &self,
        caller: &ControlTab,
        found: Option<Discovered>,
    ) -> Capabilities {
        let mode = if found.is_some() {
            live_approval(self, caller).await
        } else {
            approval(self, caller).await
        };
        let control = self.clone();
        let target = caller.clone();
        let home = self.tab_home_skills(caller).await;
        let entries = tokio::task::spawn_blocking(move || {
            let _lifecycle = control.bot_moves.blocking_read();
            let skills = control.skill_capabilities(&target, home)?;
            let (source, bot) = source(&control, &target);
            let mcp = projection(&source, &target, mode, Purpose::Session);
            let mut rows = mcp.server_capabilities(target.backend.unwrap_or(BackendId::Omp));
            if let Some(found) = found {
                if found.bot != bot
                    || control.turn_scope_of(&target).is_some()
                    || !current(&control.host.state(), &target)
                {
                    return None;
                }
                // Approval and bot grants can change while tools/list is pending.
                // Compare the actual discovery projection, including a downgrade
                // that replaces a project definition with a user server.
                let live = if mode == ApprovalMode::FullAccess {
                    mcp.server_fingerprints()
                } else {
                    projection(&source, &target, mode, Purpose::ToolsList).server_fingerprints()
                };
                UserMcp::invalidate_stale(std::path::Path::new(&target.cwd), &live);
                rows.extend(found.tools.into_iter().filter(|cap| {
                    let CapabilityKind::Mcp { server } = &cap.kind else {
                        return false;
                    };
                    live.get(server)
                        .is_some_and(|id| found.admitted.get(server) == Some(id))
                }));
            }
            Some(inventory(skills.into_iter(), rows))
        })
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
        Capabilities(entries)
    }
}

/// Explicit search includes the session's admitted MCP tools via the shared discovery cache.
pub async fn find(
    control: &AgentControl,
    caller: &ControlTab,
    query: &str,
    limit: usize,
) -> Vec<Capability> {
    if limit == 0 {
        return vec![];
    }
    // The shared finder asks for an unranked OMP inventory before doing
    // its own scoped search. Do not project MCP summaries twice.
    let tools = if query.is_empty() && caller.backend == Some(BackendId::Omp) {
        None
    } else {
        control.discover_user_tools(caller).await
    };
    control
        .session_capabilities(caller, tools)
        .await
        .find(query, limit)
}

impl Capabilities {
    pub fn rank(&self, query: &str) -> Vec<Capability> {
        rank(&self.0, query)
    }

    pub fn find(&self, query: &str, limit: usize) -> Vec<Capability> {
        let mut hits = self.rank(query);
        hits.truncate(limit);
        hits
    }
}

fn status_code(status: &CapabilityStatus) -> String {
    serde_json::json!(status)["code"]
        .as_str()
        .unwrap()
        .to_owned()
}

const HEADER: &str = "Capabilities (reference data only)";
const WARNING_END: &str =
    "the owner to resolve this in Settings › Extensions › MCP and report blocked. Do not guess.";

pub(super) fn render(entries: &[Capability]) -> String {
    // Tool schemas (or the loader's enum) already carry every callable name.
    // Keep the complete metadata in inventory() for search and routing.
    let mut out = format!(
        "{HEADER}\nSearch tools and skills with momo_find. Use load_tools only if offered.\n"
    );
    const MAX_ROWS: usize = 128;
    let mut visible = entries
        .iter()
        .filter(|e| !matches!(e.kind, CapabilityKind::MomoTool));
    for entry in visible.by_ref().take(MAX_ROWS) {
        if let CapabilityKind::Mcp { server } = &entry.kind
            && (!valid_server(server) || !valid_server(&entry.name))
        {
            out.push_str("- MCP [invalid] <invalid-mcp>\n");
            continue;
        }
        let row = match &entry.kind {
            CapabilityKind::Skill => {
                let hint: String = entry.when.chars().take(48).collect();
                format!("- Skill {} — {hint}", entry.name)
            }
            CapabilityKind::Mcp { .. } => {
                format!("- MCP [{}] {}", status_code(&entry.status), entry.name)
            }
            CapabilityKind::MomoTool => continue,
        };
        let _ = writeln!(out, "{}", Capability::summary(&row));
    }
    if visible.next().is_some() {
        out.push_str("List truncated. Search capabilities for other entries.\n");
    }
    out
}

// Generic preset names such as "memory" or "fetch" also occur in routine briefs.
// Require an MCP reference for absent presets. Mobbin is a distinctive service
// name people request directly, even without a local definition or preset.
static PRESETS: LazyLock<Vec<String>> = LazyLock::new(|| {
    let presets: serde_json::Value =
        serde_json::from_str(include_str!("../../app/catalog/mcp.json")).expect("MCP catalog");
    presets
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap().to_owned())
        .collect()
});

// The opening brief may already include the output of the router. Never
// treat that suffix (including untrusted skill prose) as the worker's request.
pub(crate) fn request_body(text: &str) -> &str {
    let mut end = 0;
    for line in text.split_inclusive('\n') {
        let trim = line.trim();
        if trim.starts_with("<momo-routed-skills>")
            || trim == "<momo-bot-note>"
            || trim == HEADER
            || (trim.starts_with("MCP \"") && trim.ends_with(WARNING_END))
        {
            break;
        }
        end += line.len();
    }
    &text[..end]
}

fn mentioned(text: &str, name: &str) -> bool {
    let ident = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-');
    text.match_indices(name).any(|(i, _)| {
        let rest = &text[i + name.len()..];
        let left = &text[..i];
        if left.ends_with("mcp__") && rest.starts_with("__") {
            return true;
        }
        // Don't match a shorter configured name inside a dotted identifier.
        if left.trim_end_matches(['.', ':']).ends_with(ident)
            || rest
                .strip_prefix(['.', ':'])
                .is_some_and(|s| s.starts_with(ident))
        {
            return false;
        }
        let suffix = rest.split(|c| !ident(c)).next().unwrap_or_default();
        suffix.is_empty() || PARTICLES.contains(&suffix)
    })
}

fn explicit_name(name: &str, quoted: bool) -> bool {
    // Unregistered non-ASCII words before MCP are usually prose. A quote
    // or a tool ID disambiguates them. Configured names match independently.
    (name.is_ascii() || quoted)
        && valid_server(name)
        && !matches!(
            name,
            "mcp"
                | "use"
                | "add"
                | "the"
                | "a"
                | "an"
                | "for"
                | "to"
                | "my"
                | "new"
                | "via"
                | "with"
                | "install"
                | "connect"
                | "configure"
                | "list"
                | "manage"
                | "check"
                | "find"
                | "test"
                | "search"
                | "enable"
                | "disable"
                // MCP annotations in a work brief are protocol fields. An
                // actual configured server still matches independently.
                | "readonlyhint"
                | "annotations.readonlyhint"
                | "native"
                | "external"
                | "all"
        )
}

// A period within acme.design belongs to the name. Terminal punctuation
// and line breaks always end a potential "<name> MCP" pair.
fn explicit_servers(text: &str) -> BTreeSet<&str> {
    let mut names = BTreeSet::new();
    for line in text.split(['\r', '\n', '\u{2028}', '\u{2029}']) {
        let mut previous = None;
        for raw in line.split(char::is_whitespace).filter(|s| !s.is_empty()) {
            let quoted = ['`', '"', '\'']
                .into_iter()
                .any(|q| raw.starts_with(q) && raw.ends_with(q));
            let raw = raw.trim_matches(['`', '"', '\'', '(', ')']);
            let word = raw.trim_end_matches(['.', '!', '?', '。', '！', '？', ',', ';', ':']);
            let bare = word.trim_matches(['`', '"', '\'', '(', ')']);
            let token = if quoted { bare } else { identifier(bare) };
            if let Some((name, _)) = token.strip_prefix("mcp__").and_then(|s| s.split_once("__"))
                && valid_server(name)
            {
                names.insert(name);
            }
            if token == "mcp"
                && let Some((name, quoted)) = previous
                && explicit_name(name, quoted)
            {
                names.insert(name);
            }
            if let Some(("mcp", _)) = previous
                && PRESETS.iter().any(|preset| preset == token)
            {
                names.insert(token);
            }
            previous = (word.len() == raw.len()).then_some((token, quoted));
        }
    }
    names
}

// A worker can report a missing server or quote a router note. Remove
// complete reports before request_body sees those notes, keeping any
// instructions after the closing tag and the boundary between requests.
fn without_reports(mut text: &str) -> Cow<'_, str> {
    let mut kept = String::new();
    while let Some((start, _)) = text.match_indices("<momo-mail").find(|(i, tag)| {
        let rest = &text[i + tag.len()..];
        rest.starts_with('>') || rest.starts_with(char::is_whitespace)
    }) && let Some((_, after)) = text[start..].split_once("</momo-mail>")
    {
        kept.push_str(&text[..start]);
        kept.push('\n');
        text = after;
    }
    if kept.is_empty() {
        return Cow::Borrowed(text);
    }
    kept.push_str(text);
    Cow::Owned(kept)
}

pub(super) fn warning(
    entries: &[Capability],
    request: &str,
    mut fresh: impl FnMut(&str, &str) -> bool,
) -> Option<String> {
    use CapabilityStatus::*;
    let text = request_body(&without_reports(request)).to_lowercase();
    let mut states = BTreeMap::new();
    for entry in entries {
        if let CapabilityKind::Mcp { server } = &entry.kind
            && valid_server(server)
        {
            let key = server.to_lowercase();
            if entry.status == Ready {
                states.insert(key, &entry.status);
            } else {
                states.entry(key).or_insert(&entry.status);
            }
        }
    }
    states.entry("mobbin".into()).or_insert(&NotInstalled);
    for name in explicit_servers(&text) {
        // A Korean name may itself end in a particle. Prefer configured
        // names before interpreting a spelling with a suffix as a new MCP.
        if !PARTICLES.iter().any(|p| {
            name.strip_suffix(p)
                .is_some_and(|stem| states.contains_key(stem))
        }) {
            states.entry(name.to_owned()).or_insert(&NotInstalled);
        }
    }
    let mut unavailable = Vec::new();
    let mut deferred = false;
    for (name, status) in states {
        if matches!(status, Ready | Reserved) || !mentioned(&text, &name) {
            continue;
        }
        let code = status_code(status);
        if !fresh(&name, &code) {
            continue;
        }
        let action = match status {
            NotInstalled => "install",
            SignInNeeded | CredentialSealed => "sign in",
            Expired => "sign in again",
            NotAllowed => "review access",
            Disabled => "enable",
            Unsupported { .. } => "choose a supported backend or transport",
            Deferred => {
                deferred = true;
                "check available tools first"
            }
            _ => "check configuration",
        };
        let safe = serde_json::json!(Capability::summary(&name)).to_string();
        unavailable.push(format!("{safe} [{code}] ({action})"));
    }
    if unavailable.is_empty() {
        return None;
    }
    let condition = if deferred {
        "If still unavailable, ask"
    } else {
        "Ask"
    };
    Some(format!(
        "MCP {}. {condition} {WARNING_END}",
        unavailable.join(", ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::ProviderCliKind;

    fn warning(entries: &[Capability], request: &str) -> Option<String> {
        super::warning(entries, request, |_, _| true)
    }

    #[test]
    fn capabilities_skip_codes_are_one_line_and_never_include_transport_data() {
        for reason in [
            UserMcpSkip::SignInNeeded,
            UserMcpSkip::SignInExpired,
            UserMcpSkip::Disabled,
            UserMcpSkip::NotAllowed,
            UserMcpSkip::Unsupported,
            UserMcpSkip::Invalid,
        ] {
            let mcp = UserMcp {
                skipped: vec![("Mobbin".into(), reason)],
                ..Default::default()
            };
            let mut caps = mcp.server_capabilities(BackendId::ProviderCli(ProviderCliKind::Codex));
            caps[0].when = "token=private".into();
            caps[0].call_hint = "Authorization: secret".into();
            let line = warning(&caps, "Mobbin\nUse MOBBIN").unwrap();
            assert_eq!(line.lines().count(), 1);
            assert!(
                line.contains(reason.code())
                    && line.contains("Settings › Extensions › MCP")
                    && line.contains("blocked")
            );
            assert!(!line.contains("private") && !line.contains("secret"));
            assert!(warning(&caps, "mobbinish").is_none());
            caps[0].status = CapabilityStatus::Ready;
            assert!(warning(&caps, "Mobbin").is_none());
        }
        assert!(warning(&[], "Fix GitHub workflows and fetch memory").is_none());
        assert!(
            warning(&[], "Use Figma MCP")
                .unwrap()
                .contains("not_installed")
        );
        assert!(
            warning(&[], "Use mcp__my_search__query")
                .unwrap()
                .contains("not_installed")
        );
        assert!(warning(&[], "Use mcp__momo__momo_skill").is_none());
    }

    #[test]
    fn capabilities_short_stable_and_searchable() {
        let mut cap = TOOLS[0].clone();
        cap.kind = CapabilityKind::Skill;
        cap.name = "한글".into();
        cap.when = "한 🦀\n".repeat(80);
        let mut entries = inventory(std::iter::once(cap), vec![]);
        assert_eq!(entries.len(), Tool::ALL.len() + 1);
        let text = render(&entries);
        assert!(text.lines().all(|s| s.chars().count() <= 96));
        assert!(text.contains("- Skill 한글") && text.contains("momo_find"));
        assert!(!text.contains("momo_session_read"));
        assert!(text.lines().last().unwrap().chars().count() <= 64);
        for tool in Tool::ALL {
            assert_eq!(rank(&entries, tool.name())[0].name, tool.name());
        }
        entries.reverse();
        assert_eq!(text, render(&rank(&entries, "")));
        assert_eq!(
            rank(&entries, "momo_session_read")[0].name,
            "momo_session_read"
        );
        assert!(rank(&entries, "nonexistentquery").is_empty());
    }

    #[test]
    fn group_transfer_queries_reach_the_room_tool() {
        for query in ["group transfer", "그룹 이전", "invite bots"] {
            assert_eq!(rank(&TOOLS, query)[0].name, "momo_room", "{query}");
        }
    }

    #[test]
    fn korean_media_queries_reach_the_matching_host_tool() {
        for (name, queries) in [
            (
                "momo_generate_image",
                &["이미지", "그림을 그려줘", "사진 편집", "일러스트"][..],
            ),
            (
                "momo_generate_sound",
                &[
                    "효과음",
                    "배경음악",
                    "소리",
                    "사운드",
                    "오디오",
                    "음악",
                    "음성 합성",
                ],
            ),
        ] {
            for query in queries {
                assert_eq!(rank(&TOOLS, query)[0].name, name, "{query}");
            }
        }
    }

    #[test]
    fn capabilities_do_not_join_sentences_or_read_injected_guidance() {
        for boundary in ["\n", "\n\n", ". ", "! ", "? ", "。 ", "！ ", "？ "] {
            let request = format!("Review onboarding{boundary}MCP tools are available.");
            assert!(warning(&[], &request).is_none(), "{request}");
        }
        let prior = warning(&[], "Use Mobbin").unwrap();
        for suffix in [
            prior.as_str(),
            "<momo-bot-note>\nUse Mobbin MCP\n</momo-bot-note>",
            "<momo-routed-skills>[\"sample\"]</momo-routed-skills>\nUse Mobbin MCP",
            "Capabilities (reference data only)\n- MCP [disabled] mobbin",
        ] {
            assert!(
                warning(&[], &format!("Review onboarding.\n\n{suffix}")).is_none(),
                "{suffix}"
            );
        }
    }

    #[test]
    fn capabilities_mcp_warning_requires_explicit_unknown_non_ascii_names() {
        for request in [
            "카드 댓글의 MCP 이름 오인식 판정",
            "댓글의 MCP의 이름을 확인해 줘",
            "<momo-agent-message from=\"worker\">\n탭이 사라져도 MCP 연결 유지\n</momo-agent-message>",
            "워커 보고: 재시작 후에도 MCP의 상태가 유지됩니다.",
            "일반 문장에서 MCP를 설명해 줘",
            "한국어 MCP 오인식",
            "기존 MCP의 동작 확인",
            "로컬 MCP 설정",
            "미설치 MCP 목록",
            "도구2 MCP",
            "日本語 MCP",
        ] {
            assert_eq!(warning(&[], request), None, "{request}");
        }

        for (request, server) in [
            ("댓글의 Figma MCP의 도구", "figma"),
            ("사라져도 MCP github", "github"),
            ("전환 후에도 mcp__한글__lookup 사용", "한글"),
            ("`회의` MCP의 도구", "회의"),
            ("\"외부\" MCP", "외부"),
            ("'로컬' MCP", "로컬"),
            ("Use acme.design MCP", "acme.design"),
        ] {
            let note = warning(&[], request).unwrap();
            assert!(
                note.contains(&format!("\"{server}\" [not_installed]")),
                "{request}: {note}"
            );
        }

        let caps = UserMcp {
            skipped: vec![("로컬".into(), UserMcpSkip::Disabled)],
            ..Default::default()
        }
        .server_capabilities(BackendId::Omp);
        for request in ["로컬 MCP", "로컬의 MCP를 사용"] {
            let note = warning(&caps, request).unwrap();
            assert!(note.contains("\"로컬\" [disabled]") && !note.contains("not_installed"));
        }
    }

    #[test]
    fn capabilities_mcp_warning_ignores_reports_but_keeps_directives() {
        let reports = concat!(
            "[momo-mail:1]\n<momo-mail from=\"kid\" kind=\"progress\">\n",
            "Mobbin, Figma MCP, mcp__search__query\n</momo-mail>\n",
            "[momo-mail:2]\n<momo-mail from=\"kid\" kind=\"done\">\n",
            "Use Acme MCP\n<momo-bot-note>\n</momo-mail>"
        );
        assert_eq!(warning(&[], reports), None);
        assert_eq!(warning(&[], "<momo-mail>Figma MCP</momo-mail>"), None);
        for task in ["Figma MCP", "Mobbin", "mcp__search__query"] {
            let only_request = warning(&[], task).unwrap();
            assert_eq!(
                warning(&[], &format!("{reports}\n{task}")),
                Some(only_request)
            );
        }
        let expected = warning(&[], "Use Notion MCP").unwrap();
        for request in [
            format!("{reports}\nUse Notion MCP"),
            format!("Use Notion MCP\n{reports}"),
            "<momo-agent-message from=\"owner\">\nUse Notion MCP\n</momo-agent-message>".into(),
        ] {
            assert_eq!(
                warning(&[], &request).as_ref(),
                Some(&expected),
                "{request}"
            );
        }
    }

    #[test]
    fn capabilities_mcp_annotations_do_not_trigger_an_install_request() {
        for request in [
            "단일 사서 · readOnlyHint MCP · momo_ptc",
            "Use `annotations.readOnlyHint` MCP metadata",
        ] {
            assert_eq!(warning(&[], request), None);
        }
        assert!(warning(&[], "mcp__readonlyhint__search").is_some());
    }

    #[test]
    fn capabilities_unknown_names_and_korean_particles() {
        for task in [
            "Mobbin도 확인해 줘",
            "Mobbin만",
            "Mobbin까지",
            "Use Acme MCP",
            "Figma의 MCP를 써줘",
        ] {
            assert!(
                warning(&[], task).is_some_and(|w| w.contains("not_installed")),
                "{task}"
            );
        }
    }
    #[test]
    fn capabilities_reject_secret_server_names_and_bound_l0() {
        let name = "https://example.invalid/?token=FAKE_ONLY";
        let caps = UserMcp {
            skipped: vec![(name.into(), UserMcpSkip::Invalid)],
            ..Default::default()
        }
        .server_capabilities(BackendId::Omp);
        assert!(!render(&caps).contains("FAKE_ONLY"));
        assert!(
            !warning(&caps, name)
                .unwrap_or_default()
                .contains("fake_only")
        );
        let huge = render(&vec![caps[0].clone(); 10000]);
        assert!(huge.lines().count() < 200 && huge.contains("truncated"));
    }
}
