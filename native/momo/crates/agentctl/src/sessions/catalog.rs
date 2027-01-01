//! A person's owner-scoped sidebar. The stock helper still owns stock parsing. Journal headers and
//! live owner lanes add rows even when stock is unavailable. Only the host resolves a journal ref.
use crate::agent::journal::{
    JOURNAL_FORMAT_VERSION, JournalDeleteSource, JournalHeader, JournalStore,
    conversation_messages_to_omp_transcript_with_timestamps, format_direct_resume_id,
    usable_session_title, validate_journal_id,
};
use crate::agent::registry::AdapterRegistry;
use crate::agent::types::{BackendId, ResumeHandle};
use crate::agentctl::journal::bots::{BotFolders, BotStorage};
use crate::agentctl::journal::ownership::Ledger;
use crate::profiles::{Profiles, key};
use crate::relock::Relock;
use crate::server::{Fault, Registry, Reply};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

const JOURNAL: &str = "momo-journal:";

pub fn journal_ref(backend: BackendId, id: &str) -> String {
    format!("{JOURNAL}{backend}:{id}")
}

/// The file of this computer that holds the saved session `listed` (a session file, or a journal's ref).
pub(crate) fn transcript_file(profile: Option<&Path>, listed: &str) -> Option<PathBuf> {
    let Some(reference) = listed.strip_prefix(JOURNAL) else {
        return Path::new(listed).is_absolute().then(|| listed.into());
    };
    let (_, id) = reference.split_once(':')?;
    let store = JournalStore::new(profile?.join("agent-journals"));
    store.path_for(id).ok()
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Scope {
    profile: PathBuf,
    bots: BotStorage,
}

struct Audience {
    ledger: Ledger,
    accounts: HashMap<String, BackendId>,
    managed: HashSet<String>,
    /// The journal ids of `managed`, by the backend whose naming made them: every journal of a list asks.
    managed_journals: RefCell<HashMap<BackendId, HashSet<String>>>,
    foreign: Vec<PathBuf>,
    /// `foreign` as the disk names them, asked once per list: every row of a list would ask for every one of them.
    #[cfg(windows)]
    foreign_real: std::cell::OnceCell<Vec<PathBuf>>,
    /// What `visible` said of a folder: the sessions of a list share a few.
    seen: RefCell<HashMap<String, bool>>,
    bots: BotFolders,
}

pub(crate) fn enabled_accounts(profile: &Path) -> HashMap<String, BackendId> {
    crate::accounts::AccountRegistry::load_accounts_readonly(profile)
        .into_iter()
        .filter(|account| account.enabled)
        .map(|account| (account.id, account.backend))
        .collect()
}

impl Audience {
    fn load(scope: Scope) -> Result<(Self, JournalStore), Fault> {
        let bots = scope
            .bots
            .load()
            .ok_or_else(|| unavailable("Bot registry unavailable"))?;
        let foreign = Profiles::new(&scope.profile).foreign_folders()?;
        let managed = crate::agentctl::service::paired_item::bound_sessions(&scope.profile)
            .ok_or_else(|| unavailable("Worker registry unavailable"))?;
        Ok((
            Self {
                ledger: Ledger::load(&scope.profile)
                    .map_err(|_| unavailable("Bot ownership unavailable"))?,
                accounts: enabled_accounts(&scope.profile),
                bots,
                foreign,
                managed,
                managed_journals: RefCell::default(),
                #[cfg(windows)]
                foreign_real: std::cell::OnceCell::new(),
                seen: RefCell::default(),
            },
            JournalStore::new(scope.profile.join("agent-journals")),
        ))
    }

    fn visible(&self, cwd: &str) -> bool {
        if let Some(seen) = self.seen.borrow().get(cwd) {
            return *seen;
        }
        let visible = !self.is_foreign(&PathBuf::from(key(cwd)));
        self.seen.borrow_mut().insert(cwd.to_owned(), visible);
        visible
    }

    fn is_foreign(&self, folder: &Path) -> bool {
        let named = self.foreign.iter().any(|root| folder.starts_with(root));
        #[cfg(windows)]
        if !named
            && !self.foreign.is_empty()
            && let Ok(real) = folder.canonicalize()
        {
            let roots = self.foreign_real.get_or_init(|| {
                self.foreign
                    .iter()
                    .filter_map(|root| root.canonicalize().ok())
                    .collect()
            });
            return roots.iter().any(|root| real.starts_with(root));
        }
        named
    }

    /// `lane` runs a session of the owner's list: no worker's, deleted, foreign or bot's one.
    fn lists(&self, lane: &Lane) -> bool {
        !lane.session_path.as_ref().is_some_and(|id| {
            self.managed.contains(id) || super::deleted::has_of(id, None, lane.backend)
        }) && self.visible(&lane.cwd)
            && self
                .bots
                .owner(&lane.cwd, lane.session_path.as_deref(), None)
                .is_none()
    }

    /// A worker's journal, by a session id this owner manages.
    fn manages(&self, header: &JournalHeader) -> bool {
        self.managed_journals
            .borrow_mut()
            .entry(header.backend)
            .or_insert_with(|| {
                self.managed
                    .iter()
                    .filter_map(|id| AdapterRegistry::journal_id(header.backend, id))
                    .collect()
            })
            .contains(&header.journal_id)
    }

    fn native_visible(
        &self,
        header: &JournalHeader,
        allow_bot: impl FnOnce(&str, &str) -> bool,
    ) -> bool {
        if !super::ownership::published(&self.ledger, header) || self.manages(header) {
            return false;
        }
        let native_id = match header.backend {
            BackendId::DirectApi(_) => Some(format_direct_resume_id(&header.journal_id)),
            _ => header.metadata.get("catalogNativeId").cloned(),
        };
        if super::deleted::has(
            &format!("{JOURNAL}{}:{}", header.backend, header.journal_id),
            None,
        ) || native_id
            .as_ref()
            .is_some_and(|id| super::deleted::has_of(id, None, Some(header.backend)))
        {
            return false;
        }

        let Some(cwd) = header.cwd.as_deref().and_then(Path::to_str) else {
            return false;
        };
        // A verbatim Windows path can contain forward slashes which Path
        // would otherwise treat as part of a component during validation.
        #[cfg(windows)]
        let Some(ref cwd) = crate::agentctl::service::host::windows_session_path(cwd) else {
            return false;
        };
        #[cfg(not(windows))]
        if !Path::new(cwd).is_absolute() || cwd.split('/').any(|part| part == "..") {
            return false;
        }
        header.backend != BackendId::Omp
            && self.visible(cwd)
            && match self.bots.owner(cwd, native_id.as_deref(), None) {
                None => true,
                Some(Some(id)) => !self.ledger.blocked(id) && allow_bot(id, cwd),
                Some(None) => false,
            }
    }
}

/// Apply catalog ownership to an exact worker file outside the default stock index.
pub(super) fn worker_visible(
    profile: PathBuf,
    bots: Value,
    path: &str,
    cwd: &str,
) -> Result<bool, Fault> {
    let (audience, _) = Audience::load(Scope {
        profile,
        bots: serde_json::from_value(bots).map_err(Fault::internal)?,
    })?;
    Ok(!audience.managed.contains(path)
        && audience.visible(cwd)
        && audience.bots.owner(cwd, Some(path), None).is_none())
}

fn unavailable(reason: &str) -> Fault {
    Fault::new("session_unavailable", reason)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Lane {
    owner_ref: String,
    #[serde(default)]
    continued_from: Vec<String>,
    tab_id: Option<String>,
    cwd: String,
    kind: String,
    backend: Option<BackendId>,
    session_path: Option<String>,
    journal_id: Option<String>,
    opened_by_session: Option<String>,
    title: Option<String>,
    stamp: i64,
    status: String,
}

impl Lane {
    /// The saved row this lane runs, by the name it has for it now.
    fn saved(&self) -> Option<String> {
        match self.backend {
            Some(backend) if backend != BackendId::Omp => self
                .journal_id
                .clone()
                .or_else(|| {
                    // Hosted lanes report their handle's session path, including its Momo-issued pending id.
                    AdapterRegistry::journal_id(backend, self.session_path.as_deref()?)
                })
                .map(|id| journal_ref(backend, &id)),
            _ => self.session_path.clone(),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct List {
    #[serde(flatten)]
    scope: Scope,
    device: String,
    stock: Option<Vec<Value>>,
    stock_ready: Option<bool>,
    lanes: Vec<Lane>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Lookup {
    #[serde(flatten)]
    scope: Scope,
    session_ref: String,
    #[serde(default)]
    hidden: Vec<String>,
    /// The bot whose registered chat a person picks (`tail` only).
    #[serde(default)]
    bot: Option<String>,
}

fn journal_native_id(header: &JournalHeader) -> Option<String> {
    let native = match header.backend {
        BackendId::DirectApi(_) => format_direct_resume_id(&header.journal_id),
        BackendId::ProviderCli(_) => header.metadata.get("catalogNativeId")?.clone(),
        BackendId::Omp => return None,
    };
    if AdapterRegistry::journal_id(header.backend, &native).as_deref() != Some(&header.journal_id) {
        return None;
    }
    Some(native)
}

fn resume(header: &JournalHeader, accounts: &HashMap<String, BackendId>) -> Option<ResumeHandle> {
    let native = journal_native_id(header)?;
    // An older header may prove the conversation but not the owning account.
    let account = header.metadata.get("accountId")?.clone();
    if accounts.get(&account) != Some(&header.backend) {
        return None;
    }
    let mut handle = ResumeHandle::new(header.backend, native);
    handle.cwd.clone_from(&header.cwd);
    handle.set_account_id(account);
    Some(handle)
}

fn row(path: &str, cwd: &str, title: Option<&String>, stamp: i64) -> Value {
    let stamp = crate::schedules::rules::iso(stamp);
    json!({"path":path,"id":path,"cwd":cwd,"title":title,"created":stamp,"modified":stamp,
        "size":0,"messageCount":0,"firstMessage":"","status":"unknown","sessionRef":path})
}

#[derive(Deserialize)]
struct AgentFilter {
    hidden: Vec<String>,
    #[serde(default)]
    held: HashSet<String>,
    search: Option<JournalSearch>,
}

#[derive(Deserialize)]
struct JournalSearch {
    query: super::snippet::Query,
    paths: HashSet<String>,
}

pub(super) fn journal_match(
    store: &JournalStore,
    header: &JournalHeader,
    tokens: &[super::snippet::Token],
) -> Option<String> {
    let history = store.catalog_history(&header.journal_id).ok()?;
    if !read_of(&history, header) {
        return None;
    }
    match_messages(&history, tokens).map(|(_, line)| line)
}

fn match_messages(
    history: &crate::agent::journal::JournalSnapshot,
    tokens: &[super::snippet::Token],
) -> Option<(usize, String)> {
    let first = tokens.first()?;
    let mut matched = vec![false; tokens.len()];
    let mut best = None;
    let mut solved = false;
    for (position, message) in history.messages.iter().enumerate() {
        if message.role == crate::agent::backends::direct_api::ConversationRole::Tool {
            continue;
        }
        let lines = message
            .content
            .lines()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        for line in crate::redact::secret_lines(&lines) {
            let lower = super::snippet::lowercase(&line);
            for (seen, token) in matched.iter_mut().zip(tokens) {
                *seen |= token.contains(&lower);
            }
            if !solved && first.contains(&lower) {
                let fix = super::search::resolution(&line);
                if best.is_none() || fix {
                    solved = fix;
                    best = Some((position + 1, line.chars().take(200).collect()));
                }
            }
        }
    }
    if matched.iter().all(|hit| *hit) {
        best
    } else {
        None
    }
}

pub(super) fn retain_authorized(
    profile: &Path,
    bots: Value,
    hidden: &[String],
    hits: &mut Vec<Value>,
    here: impl Fn(&str) -> bool,
) -> Result<(), Fault> {
    let (audience, store) = Audience::load(Scope {
        profile: profile.to_owned(),
        bots: serde_json::from_value(bots).map_err(Fault::invalid_params)?,
    })?;
    hits.retain(|hit| {
        let Some(path) = hit["path"].as_str() else {
            return false;
        };
        !path.starts_with(JOURNAL)
            || referenced_header(&store, path).is_some_and(|header| {
                audience.native_visible(&header, |_, _| false)
                    && !journal_hidden(hidden, path, &header)
                    && header
                        .cwd
                        .as_deref()
                        .and_then(Path::to_str)
                        .is_some_and(&here)
            })
    });
    Ok(())
}

/// Start with the same audience and hidden aliases as the owner's agent list.
/// The database cannot introduce a reference or supply any returned text.
pub(super) fn search_visible(
    profile: PathBuf,
    bots: Value,
    hidden: Vec<String>,
    query: &str,
    here: impl Fn(&str) -> bool,
) -> Result<Vec<Value>, Fault> {
    use super::search::index;
    let tokens = super::snippet::Query::Text(query.to_owned()).tokens();
    if tokens.is_empty() {
        return Ok(vec![]);
    }
    let scope = Scope {
        profile: profile.clone(),
        bots: serde_json::from_value(bots).map_err(Fault::invalid_params)?,
    };
    let (audience, store) = Audience::load(scope)?;
    let filter = AgentFilter {
        hidden,
        held: HashSet::new(),
        search: None,
    };
    let paths: Vec<_> = native_rows(&profile, &audience, &store, Some(&filter))
        .rows
        .into_iter()
        .filter(|(_, row)| {
            row["agentHidden"] != true
                && !row["botChatId"].is_string()
                && row["cwd"].as_str().is_some_and(&here)
        })
        .map(|(path, _)| path)
        .collect();
    let read = |path: &str| {
        let header = referenced_header(&store, path)?;
        if !audience.native_visible(&header, |_, _| false)
            || journal_hidden(&filter.hidden, path, &header)
            || !header
                .cwd
                .as_deref()
                .and_then(Path::to_str)
                .is_some_and(&here)
        {
            return None;
        }
        store
            .catalog_history(&header.journal_id)
            .ok()
            .filter(|history| read_of(history, &header))
    };
    let mut hits = Vec::new();
    let mut checked = HashSet::new();
    let mut find = |path: &str, history: &crate::agent::journal::JournalSnapshot| {
        if let Some((end, snippet)) = match_messages(history, &tokens) {
            hits.push(json!({"path":path,"snippet":snippet,"read":{"session":path,"before":end.to_string(),"limit":5}}));
        }
    };
    let matches = index::expression(query.to_lowercase().split(crate::fs::order::is_js_space))
        .and_then(|expr| {
            let mut db = index::Index::open(&profile)?;
            db.refresh(&expr, |writer| {
                for path in &paths {
                    let Some(file) = transcript_file(Some(&profile), path) else {
                        continue;
                    };
                    let Ok(meta) = file.symlink_metadata() else {
                        continue;
                    };
                    if !meta.is_file() || momo_base::fs::disk::linked(&meta) {
                        continue;
                    }
                    writer.record(&crate::sha256_hex(path.as_bytes()), &meta, || {
                        let history = read(path)?;
                        // Refresh and verify in one replay on a cold hit.
                        checked.insert(path.as_str());
                        find(path, &history);
                        let mut body = String::new();
                        for msg in history.messages {
                            if msg.role
                                != crate::agent::backends::direct_api::ConversationRole::Tool
                            {
                                body.push_str(&msg.content.to_lowercase());
                                body.push('\n');
                            }
                        }
                        Some(body)
                    })?;
                }
                Ok(())
            })
            .ok()
        });
    for path in &paths {
        if !checked.contains(path.as_str())
            && matches
                .as_ref()
                .is_none_or(|set| set.contains(&crate::sha256_hex(path.as_bytes())))
            && let Some(history) = read(path)
        {
            find(path, &history);
        }
    }
    Ok(hits)
}

fn pending_alias(header: &JournalHeader) -> Option<(&str, String, String)> {
    let pending = header.metadata.get("previousPendingId")?;
    if !matches!(header.backend, BackendId::ProviderCli(_))
        || !crate::agent::journal::is_pending_native_id(pending)
        || !crate::schedules::rules::native_session_id(pending)
    {
        return None;
    }
    let old = crate::agent::journal::cli_journal_id(header.backend, pending);
    (old != header.journal_id).then(|| (pending.as_str(), journal_ref(header.backend, &old), old))
}

/// Verify the Home's own journal only. A provisional id by itself can also name
/// a new conversation the person explicitly opened but has not used yet.
pub(crate) fn previous_pending_id(
    profile: &Path,
    folder: &str,
    home: &ResumeHandle,
) -> Option<String> {
    let id = home.journal_id()?;
    let header = JournalStore::new(profile.join("agent-journals"))
        .header(&id)
        .ok()??;
    if header.version != JOURNAL_FORMAT_VERSION
        || header.backend != home.backend
        || header.metadata.get("catalogNativeId") != Some(&home.native_id)
        || !home.compatible_with_account(header.metadata.get("accountId").map(String::as_str))
        || !crate::agentctl::runtime::same_bot_cwd(header.cwd.as_deref()?.to_str()?, folder)
    {
        return None;
    }
    pending_alias(&header).map(|(old, _, _)| old.to_owned())
}

fn journal_hidden(hidden: &[String], path: &str, header: &JournalHeader) -> bool {
    let previous = pending_alias(header);
    hidden.iter().any(|key| {
        key == path
            || previous
                .as_ref()
                .is_some_and(|(id, path, _)| key.as_str() == *id || key == path)
            || AdapterRegistry::journal_id(header.backend, key).as_deref()
                == Some(&header.journal_id)
    })
}

/// A paired agent page needs proof of the live conversation even when nothing
/// is hidden. Load only its header, then test the latest preferences on the hub.
pub struct AgentPageJournal(JournalHeader);

impl AgentPageJournal {
    pub fn open(profile: &Path, handle: &ResumeHandle) -> Option<Self> {
        if !crate::schedules::rules::native_session_id(&handle.native_id) {
            return None;
        }
        let store = JournalStore::new(profile.join("agent-journals"));
        let path = journal_ref(handle.backend, &handle.journal_id()?);
        let header = referenced_header(&store, &path)?;
        (journal_native_id(&header)? == handle.native_id).then_some(Self(header))
    }

    pub fn hidden(&self, hidden: &[String]) -> bool {
        let path = journal_ref(self.0.backend, &self.0.journal_id);
        journal_hidden(hidden, &path, &self.0)
    }
}

/// An agent can ask for a registered Home before it has a list row. Apply
/// the very same hidden aliases, including a previous provisional id.
pub(crate) fn agent_journal_hidden(
    profile: &Path,
    hidden: &[String],
    handle: &ResumeHandle,
) -> bool {
    if hidden.is_empty() {
        return false;
    }
    let Some(id) = handle.journal_id() else {
        return hidden.contains(&handle.native_id);
    };
    let path = journal_ref(handle.backend, &id);
    match JournalStore::new(profile.join("agent-journals")).header(&id) {
        Ok(Some(header)) if header.backend == handle.backend => {
            journal_hidden(hidden, &path, &header)
        }
        Ok(None) => hidden.contains(&handle.native_id) || hidden.contains(&path),
        _ => true,
    }
}

struct NativeRows {
    rows: BTreeMap<String, Value>,
    ready: bool,
    promoted: BTreeMap<String, String>,
    titled: HashSet<String>,
}

fn native_rows(
    profile: &Path,
    audience: &Audience,
    store: &JournalStore,
    agent: Option<&AgentFilter>,
) -> NativeRows {
    let tokens = agent
        .and_then(|filter| filter.search.as_ref())
        .map(|search| search.query.tokens())
        .unwrap_or_default();
    let mut rows = BTreeMap::new();
    let mut native_ready = true;
    let mut promoted = BTreeMap::new();
    let mut titled = HashSet::new();
    // Unchanged journals of a watched folder come from the last list's reads; each row below is made anew.
    match super::catalog_watch::catalog_headers(store) {
        Ok(listed) => {
            for (id, read) in listed {
                let (header, modified) = match read {
                    Ok(Some(meta)) => meta,
                    Ok(None) => continue,
                    Err(_) => {
                        native_ready = false;
                        continue;
                    }
                };
                let path = journal_ref(header.backend, &id);
                // The bot service owns opening, history and edits. An agent's
                // stored list may identify the registered Home by its journal.
                let mut home = None;
                if !audience.native_visible(&header, |id, cwd| {
                    if agent.is_some_and(|filter| filter.search.is_none()) {
                        home = audience.bots.native_home(id, cwd, &header, &path);
                    }
                    home.is_some()
                }) {
                    continue;
                }
                if let Some((_, old, _)) = pending_alias(&header) {
                    promoted.insert(old, path.clone());
                }
                if header.assigned_title().is_some() {
                    titled.insert(path.clone());
                }
                let cwd = header
                    .cwd
                    .as_deref()
                    .and_then(Path::to_str)
                    .unwrap_or_default();
                let mut item = row(
                    &path,
                    cwd,
                    header.display_title(),
                    header.created_at_ms as i64,
                );
                item["modified"] = json!(crate::schedules::rules::iso(modified as i64));
                // The launcher marks every quick chat in the existing profile kind store.
                let native_id = header
                    .metadata
                    .get("catalogNativeId")
                    .cloned()
                    .unwrap_or_else(|| format_direct_resume_id(&id));
                if super::kinds::which(
                    Some(&profile.join("session-kinds.json")),
                    &[&id, &native_id],
                )
                .contains(&true)
                {
                    item["kind"] = json!("chat");
                }
                item["catalogHistory"] = json!(true);
                item["historyOnly"] = json!(resume(&header, &audience.accounts).is_none());
                if let Some((id, name)) = home {
                    item["botChatId"] = json!(id);
                    item["title"] = json!(crate::agentctl::service::work::home_chat_title(name));
                }
                if let Some(agent) = agent {
                    if journal_hidden(&agent.hidden, &path, &header) {
                        if agent.search.is_some() {
                            continue;
                        }
                        item["agentHidden"] = json!(true);
                        item["title"] = Value::Null;
                    } else if let Some(search) = &agent.search {
                        if !search.paths.contains(&path) {
                            continue;
                        }
                        let Some(snippet) = journal_match(store, &header, &tokens) else {
                            continue;
                        };
                        item["snippet"] = json!(snippet);
                    } else if agent.held.contains(&native_id)
                        && AdapterRegistry::journal_id(header.backend, &native_id).as_ref()
                            == Some(&id)
                    {
                        // The pool holds the provider id. Keep only the verified
                        // journal reference in an agent's copy of the list.
                        item["heldOnHost"] = json!(true);
                    }
                }
                rows.insert(path, item);
            }
        }
        Err(_) => native_ready = false,
    }
    // The CLI writes its confirmed journal before retiring the pending journal. Both hold the same turns.
    for old in promoted.keys() {
        rows.remove(old);
    }
    NativeRows {
        rows,
        ready: native_ready,
        promoted,
        titled,
    }
}

const CONTINUED: &str = "momo-continued:";

/// An owner can obtain a file after its first turn. Keep its first ref while the saved
/// row exists. Attaching still resolves the current live holder, which may have changed.
#[derive(Default)]
struct OwnerRefs {
    saved: BTreeMap<String, String>,
    unsaved: HashSet<String>,
}

type OwnerKey = (PathBuf, String);

static REFS: LazyLock<Mutex<HashMap<OwnerKey, OwnerRefs>>> = LazyLock::new(Default::default);

/// The refs this owner's lists keep, from the file the last run left on the first ask.
fn owner_refs(catalogs: &mut HashMap<OwnerKey, OwnerRefs>, key: OwnerKey) -> &mut OwnerRefs {
    let profile = key.0.clone();
    catalogs.entry(key).or_insert_with(|| OwnerRefs {
        unsaved: HashSet::new(),
        saved: profile
            .canonicalize()
            .ok()
            .and_then(|p| super::open_checked(&p.join("owner-session-refs.json")))
            .and_then(|f| serde_json::from_reader(f).ok())
            .unwrap_or_default(),
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Opening {
    #[serde(flatten)]
    scope: Scope,
    device: String,
    lanes: Vec<Lane>,
    session_ref: String,
}

/// What an open reads of a row: its path and the lane that runs it, if any.
#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Opened {
    path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    live_ref: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    owner_tab_id: Option<String>,
}

/// The row `session_ref` names, from the journal, the lanes and the refs the lists keep: a list reads every session of
/// the owner, seconds on a busy computer, which a pick waited for. None is no refusal, only a case the list must
/// settle: a conversation of several lanes, a provisional or an unknown one.
pub(super) fn opened(input: Opening) -> Result<Option<Opened>, Fault> {
    let named = &input.session_ref;
    let (path, run) = {
        let mut catalogs = REFS.relock();
        let state = owner_refs(
            &mut catalogs,
            (input.scope.profile.clone(), input.device.clone()),
        );
        let mut rows = state
            .saved
            .iter()
            .filter(|(path, stable)| *stable == named && *path != named)
            .map(|(path, _)| path);
        let path = match (rows.next(), rows.next()) {
            (None, _) => named,
            (Some(path), None) => path,
            _ => return Ok(None),
        };
        if state
            .saved
            .get(path)
            .is_some_and(|stable| stable.starts_with(CONTINUED))
        {
            return Ok(None);
        }
        // A file is a row only once a list named it: it may lie outside this owner's index.
        let run: Vec<_> = input
            .lanes
            .into_iter()
            .map(|lane| {
                let saved = lane.saved();
                let listed = saved
                    .as_ref()
                    .is_some_and(|saved| state.saved.contains_key(saved));
                (lane, saved, listed)
            })
            .collect();
        (path.clone(), run)
    };
    let (audience, store) = Audience::load(input.scope)?;
    let journal = |path: &str| {
        referenced_header(&store, path)
            .filter(|h| audience.native_visible(h, |_, _| false))
            .filter(|h| {
                !h.metadata
                    .get("catalogNativeId")
                    .is_some_and(|id| crate::agent::journal::is_pending_native_id(id))
            })
    };
    let header = journal(&path);
    let provisional = header
        .as_ref()
        .and_then(pending_alias)
        .map(|(_, old, _)| old);
    let mut holders = run.into_iter().filter(|(lane, saved, _)| {
        lane.owner_ref == *named
            || lane
                .continued_from
                .iter()
                .chain(saved)
                .any(|id| id == named || *id == path || Some(id) == provisional.as_ref())
    });
    let Some((lane, saved, listed)) = holders.next() else {
        return Ok(header.is_some().then_some(Opened {
            path,
            live_ref: None,
            owner_tab_id: None,
        }));
    };
    if holders.next().is_some() || !audience.lists(&lane) {
        return Ok(None);
    }
    let path = match saved {
        // It has saved nothing yet, so only the lane itself is there to open.
        None => lane.owner_ref.clone(),
        Some(saved) if Some(&saved) == provisional.as_ref() => path,
        Some(saved) if saved.starts_with(JOURNAL) && journal(&saved).is_some() => saved,
        Some(saved) if listed && !saved.starts_with(JOURNAL) => saved,
        Some(_) => return Ok(None),
    };
    Ok(Some(Opened {
        path,
        live_ref: Some(lane.owner_ref),
        owner_tab_id: lane.tab_id,
    }))
}

pub(super) fn list(input: List) -> Result<Reply, Fault> {
    let catalog_key = (input.scope.profile.clone(), input.device.clone());
    let (audience, store) = Audience::load(input.scope)?;
    let stock_ready = input.stock_ready.unwrap_or(input.stock.is_some());
    let mut rows = BTreeMap::new();
    for mut item in input.stock.into_iter().flatten() {
        let Some(path) = item["path"].as_str().map(str::to_owned) else {
            continue;
        };
        if audience.managed.contains(&path)
            || !audience.visible(item["cwd"].as_str().unwrap_or_default())
        {
            continue;
        }
        let Some(fields) = item.as_object_mut() else {
            continue;
        };
        fields.retain(|k, v| {
            matches!(
                k.as_str(),
                "path"
                    | "id"
                    | "cwd"
                    | "firstMessage"
                    | "title"
                    | "autoTitle"
                    | "created"
                    | "modified"
                    | "size"
                    | "messageCount"
                    | "status"
                    | "kind"
                    | "parentSessionPath"
                    | "promptOriginDevice"
                    | "openedBySession"
                    | "restoredFamily"
                    | "personClosedChild"
                    | "botChatId"
                    | "botId"
                    | "isBot"
            ) && !v.is_object()
                && !v.is_array()
        });
        for key in ["title", "autoTitle", "firstMessage"] {
            if item[key]
                .as_str()
                .is_some_and(|text| !text.is_empty() && !usable_session_title(text))
            {
                item[key] = if key == "firstMessage" {
                    json!("")
                } else {
                    Value::Null
                };
            }
        }
        item["sessionRef"] = json!(path);
        rows.insert(path, item);
    }
    let native = native_rows(&catalog_key.0, &audience, &store, None);
    rows.extend(native.rows);
    let NativeRows {
        ready: native_ready,
        promoted,
        titled,
        ..
    } = native;
    let mut continuations = Vec::new();
    for mut lane in input.lanes {
        lane.title = lane.title.filter(|text| usable_session_title(text));
        if !audience.lists(&lane) {
            continue;
        }
        let saved = lane.saved();
        // A backend id is not proof of a saved session. Until its source reports the
        // row, only this running holder can resolve the ref.
        let path = saved
            .map(|path| promoted.get(&path).cloned().unwrap_or(path))
            .filter(|path| rows.contains_key(path))
            .unwrap_or_else(|| lane.owner_ref.clone());
        if !lane.continued_from.is_empty() {
            continuations.push((path.clone(), lane.continued_from));
        }
        let item = rows
            .entry(path.clone())
            .or_insert_with(|| row(&path, &lane.cwd, lane.title.as_ref(), lane.stamp));
        item["liveRef"] = json!(lane.owner_ref);
        item["sessionRef"] = json!(lane.owner_ref);
        item["ownerTabId"] = json!(lane.tab_id);
        if let Some(native) = lane.backend.filter(|b| *b != BackendId::Omp) {
            item["viewPath"] = json!(lane.session_path);
            item["backendKind"] = json!(native)["provider"].clone();
        }
        item["heldOnHost"] = json!(true);
        item["ownerStatus"] = json!(lane.status);
        item["historyOnly"] = json!(false);
        if let Some(opener) = lane
            .opened_by_session
            .as_deref()
            .filter(|opener| !opener.is_empty() && *opener != path)
        {
            item["openedBySession"] = json!(opener);
        } else if item.get("personClosedChild") == Some(&json!(true))
            && let Some(fields) = item.as_object_mut()
        {
            fields.remove("openedBySession");
            fields.remove("personClosedChild");
        }
        if !titled.contains(&path) && lane.title.is_some() {
            item["title"] = json!(lane.title);
        }
        if lane.kind == "chat" {
            item["kind"] = json!("chat");
        }
    }
    let mut catalogs = REFS.relock();
    let file = catalog_key.0.join("owner-session-refs.json");
    let state = owner_refs(&mut catalogs, catalog_key);
    let refs = &mut state.saved;
    let mut changed = false;
    for (old, new) in promoted {
        if let Some(owner_ref) = refs.remove(&old) {
            refs.insert(new, owner_ref);
            changed = true;
        }
    }
    // Keep the logical session ref and suppress only the journals explicitly
    // handed to this lane. A separate chat in the same folder stays visible.
    // Never label an unsaved lane as the durable successor of a saved journal.
    let mut prior = HashSet::new();
    for (path, previous) in continuations {
        // Several switches can finish before any window asks for a new list.
        // The first saved conversation, never an intermediate id, owns the ref.
        let mut stable = None;
        for old in previous {
            if old == path || rows.get(&old).is_none_or(|row| row["heldOnHost"] == true) {
                continue;
            }
            prior.insert(old.clone());
            if refs.get(&old).is_some_and(|s| s.starts_with(CONTINUED)) {
                continue;
            }
            stable.get_or_insert_with(|| refs.get(&old).cloned().unwrap_or_else(|| old.clone()));
            if !path.starts_with("momo-live:") {
                refs.insert(old, format!("{CONTINUED}{path}"));
                changed = true;
            }
        }
        if let Some(stable) = stable {
            if path.starts_with("momo-live:") {
                if let Some(item) = rows.get_mut(&path) {
                    item["sessionRef"] = json!(stable);
                }
            } else {
                refs.insert(path, stable);
            }
        }
    }
    let before = refs.len();
    refs.retain(|path, _| {
        rows.contains_key(path)
            || if path.starts_with(JOURNAL) {
                !native_ready
            } else {
                !stock_ready
            }
    });
    changed |= refs.len() != before;
    rows.retain(|path, row| {
        row["heldOnHost"] == true
            || (!prior.contains(path)
                && !refs.get(path).is_some_and(|id| id.starts_with(CONTINUED)))
    });
    for (path, item) in &mut rows {
        if path.starts_with("momo-live:") {
            continue;
        }
        if let Some(live) = item["liveRef"].as_str()
            && state.unsaved.contains(live)
            && refs.get(path).is_none_or(|prev| prev == path)
        {
            refs.insert(path.clone(), live.into());
            changed = true;
        }
        if !refs.contains_key(path) {
            let session_ref = item["liveRef"].as_str().unwrap_or(path);
            refs.insert(path.clone(), session_ref.to_owned());
            changed |= session_ref != path;
        }
        if let Some(stable) = refs.get(path).filter(|id| !id.starts_with(CONTINUED)) {
            item["sessionRef"] = json!(stable);
        }
    }
    if changed {
        let promoted: BTreeMap<_, _> = refs
            .iter()
            .filter(|(path, session_ref)| path != session_ref)
            .collect();
        let bytes = serde_json::to_vec(&promoted)
            .map_err(|_| unavailable("Owner references unavailable"))?;
        crate::disk::tree::write_atomic_if(&file, &bytes, Some(0o600), 0o700, &|| true)?;
    }
    state.unsaved = rows
        .iter()
        .filter(|(path, _)| path.starts_with("momo-live:"))
        .filter_map(|(_, row)| row["liveRef"].as_str().map(str::to_owned))
        .collect();
    drop(catalogs);
    let sessions: Vec<_> = rows
        .into_values()
        .map(|mut item| {
            item["ownerDeviceId"] = json!(input.device);
            item
        })
        .collect();
    Reply::json(
        &json!({"sessions":sessions, "sources":{"stock":stock_ready,"native":native_ready,"live":true}}),
    )
}

fn referenced_header(store: &JournalStore, reference: &str) -> Option<JournalHeader> {
    let (backend, id) = reference.strip_prefix(JOURNAL)?.split_once(':')?;
    if validate_journal_id(id).ok()? != id {
        return None;
    }
    store
        .header(id)
        .ok()?
        .filter(|h| h.version == JOURNAL_FORMAT_VERSION && h.backend.canonical_name() == backend)
}

/// The conversation ids a tab may open the journal `reference` by: its own, and the provisional one it was promoted
/// from. A deletion or a rename by the journal's ref claims them all.
pub(super) fn journal_names(profile: &Path, reference: &str) -> Vec<String> {
    let store = JournalStore::new(profile.join("agent-journals"));
    let Some(header) = referenced_header(&store, reference) else {
        return Vec::new();
    };
    header_names(&store, &header)
}

fn header_names(store: &JournalStore, header: &JournalHeader) -> Vec<String> {
    let pending = verified_pending_alias(store, header).map(|(pending, _, _)| pending.to_owned());
    journal_native_id(header)
        .into_iter()
        .chain(pending)
        .collect()
}

/// Only the bot service can match a bot journal to its registered conversation.
/// Ordinary tab, search and history requests still exclude bot journals.
pub(crate) fn bot_journal_resume(profile: &Path, reference: &str) -> Option<ResumeHandle> {
    let store = JournalStore::new(profile.join("agent-journals"));
    let header = referenced_header(&store, reference)?;
    if !super::ownership::published(&Ledger::load(profile).ok()?, &header) {
        return None;
    }
    resume(&header, &enabled_accounts(profile))
}

/// Native conversations have stable identifiers. Only their journal header moves. The same
/// intent can be replayed or reversed after a crash between updates of two different chats.
pub fn move_bot_journal(
    profile: &Path,
    session: &str,
    from: &str,
    to: &str,
    preflight: bool,
) -> Result<(), Fault> {
    let store = JournalStore::new(profile.join("agent-journals"));
    let refused = || Fault::new("bot_folder", "Cannot verify the owner of a bot journal.");
    let header = if session.starts_with(JOURNAL) {
        referenced_header(&store, session).ok_or_else(refused)?
    } else {
        if !crate::schedules::rules::native_session_id(session) {
            return Err(refused());
        }
        let mut chats = bot_chat_journals(profile, from, session);
        if chats.foreign {
            chats = bot_chat_journals(profile, to, session);
        }
        if chats.foreign || chats.owned.len() > 1 {
            return Err(refused());
        }
        let mut handle = chats.owned.pop();
        if handle.is_none() && crate::agent::journal::is_pending_native_id(session) {
            handle = promotion(profile, None, session)?;
        }
        // An unwritten tab has no journal yet. Its lane still follows the move.
        let Some(handle) = handle else { return Ok(()) };
        let id = handle.journal_id().ok_or_else(refused)?;
        store
            .header(&id)
            .map_err(Fault::io)?
            .filter(|header| header.backend == handle.backend)
            .ok_or_else(refused)?
    };
    let cwd = header
        .cwd
        .as_deref()
        .and_then(Path::to_str)
        .ok_or_else(refused)?;
    if cwd == to {
        return Ok(());
    }
    if !crate::agentctl::runtime::same_bot_cwd(cwd, from) {
        return Err(refused());
    }
    if !preflight {
        store
            .move_catalog_cwd(
                &header.journal_id,
                header.backend,
                Path::new(cwd),
                Path::new(to),
            )
            .map_err(Fault::io)?;
    }
    Ok(())
}

/// The journals named by a bot chat's native conversation id `id`: a handle for each backend whose journal is
/// verifiably the chat's (this format, this id, the bot's `folder`), and whether any other journal carries that name
/// (unreadable, another folder, another id). Every backend's naming is tried: the registry records no backend for a
/// chat beside the Home.
pub(crate) struct BotChatJournals {
    pub(crate) owned: Vec<ResumeHandle>,
    pub(crate) foreign: bool,
    /// Only an unambiguous journal may name a registered chat.
    pub(crate) title: Option<String>,
}

pub(crate) fn bot_chat_header_matches(
    header: &JournalHeader,
    backend: BackendId,
    id: &str,
    folder: &str,
) -> bool {
    header.backend == backend
        && header.version == JOURNAL_FORMAT_VERSION
        && header
            .metadata
            .get("catalogNativeId")
            .is_none_or(|native| native == id)
        && header
            .cwd
            .as_deref()
            .and_then(Path::to_str)
            .is_some_and(|cwd| crate::agentctl::runtime::same_bot_cwd(cwd, folder))
}

pub(crate) fn bot_chat_journals(profile: &Path, folder: &str, id: &str) -> BotChatJournals {
    let store = JournalStore::new(profile.join("agent-journals"));
    let mut owned = Vec::new();
    let mut title = None;
    // Read each header once. All Direct API providers name the same file, but only
    // the provider its header names verifies it.
    let mut named = HashMap::new();
    for &backend in crate::agent::registry::DEFAULT_PREFERENCE_ORDER {
        if matches!(backend, BackendId::DirectApi(_)) != id.starts_with("direct:") {
            continue;
        }
        let Some(journal) = AdapterRegistry::journal_id(backend, id) else {
            continue;
        };
        let (read, verified) = named
            .entry(journal)
            .or_insert_with_key(|journal| (store.header(journal), false));
        let Ok(Some(header)) = read else {
            continue;
        };
        if !bot_chat_header_matches(header, backend, id, folder)
            || !Ledger::load(profile)
                .is_ok_and(|ledger| super::ownership::published(&ledger, header))
        {
            continue;
        }
        *verified = true;
        title = header.display_title().cloned();
        let mut handle = ResumeHandle::new(backend, id);
        handle.cwd = Some(folder.into());
        if let Some(account) = header.metadata.get("accountId") {
            handle.set_account_id(account);
        }
        owned.push(handle);
    }
    let foreign = named
        .values()
        .any(|(read, verified)| !verified && !matches!(read, Ok(None)));
    BotChatJournals {
        title: title.filter(|_| !foreign && owned.len() == 1),
        foreign,
        owned,
    }
}

/// The owner of a bot's chat that no tab holds, for its deletion, from this host's own records. The person's row
/// comes from the registry (`Bot.sessions`), which records only the conversation id of a chat beside the Home, and an
/// empty New chat has written no journal yet, so the request names no backend. The id must be a chat of exactly one
/// bot, and every journal of that name that bot's in one backend, or the journal its provisional id was promoted to.
/// Ok(None): no journal exists, so the deletion removes nothing on disk. Anything else stays refused.
pub(super) fn bot_chat_owner(
    profile: &Path,
    bots: Value,
    id: &str,
) -> Result<Option<DeleteOwner>, Fault> {
    let refused = || invalid_delete("Invalid session path");
    if !crate::schedules::rules::native_session_id(id) || id.starts_with(JOURNAL) {
        return Err(refused());
    }
    let records = serde_json::from_value::<BotStorage>(bots)
        .ok()
        .and_then(|storage| storage.records())
        .ok_or_else(refused)?;
    let mut owners = records.iter().filter(|bot| bot.has_session(id));
    let (Some(bot), None) = (owners.next(), owners.next()) else {
        return Err(refused());
    };
    let journals = bot_chat_journals(profile, &bot.folder, id);
    if journals.foreign || journals.owned.len() > 1 {
        return Err(refused());
    }
    let backend = match journals.owned.first() {
        Some(handle) => Some(handle.backend),
        None if crate::agent::journal::is_pending_native_id(id) => {
            match promotion(profile, None, id)? {
                Some(promoted)
                    if promoted
                        .cwd
                        .as_deref()
                        .and_then(Path::to_str)
                        .is_some_and(|cwd| {
                            crate::agentctl::runtime::same_bot_cwd(cwd, &bot.folder)
                        }) =>
                {
                    Some(promoted.backend)
                }
                Some(_) => return Err(refused()),
                None => None,
            }
        }
        None => None,
    };
    Ok(backend.map(|backend| DeleteOwner {
        backend,
        resume_handle: DeleteHandle {
            backend,
            native_id: id.to_owned(),
        },
    }))
}

fn verified(input: Lookup) -> Result<(Audience, JournalStore, JournalHeader), Fault> {
    let missing = || unavailable("Saved conversation unavailable");
    let (audience, store) = Audience::load(input.scope)?;
    let bot = input.bot.as_deref();
    let header = referenced_header(&store, &input.session_ref)
        // A journal in a bot's folder is not its chat yet: the registry names those.
        .filter(|h| {
            bot.is_none_or(|bot| {
                std::iter::once(input.session_ref.clone())
                    .chain(header_names(&store, h))
                    .any(|name| audience.bots.has_chat(bot, &name))
            })
        })
        .filter(|h| audience.native_visible(h, |id, _| Some(id) == bot))
        .ok_or_else(missing)?;
    if journal_hidden(&input.hidden, &input.session_ref, &header) {
        return Err(missing());
    }
    Ok((audience, store, header))
}

/// The file was opened again to read its rows: they count only when it still is the conversation `header` was checked for.
fn read_of(snapshot: &crate::agent::journal::JournalSnapshot, header: &JournalHeader) -> bool {
    snapshot.backend == Some(header.backend) && snapshot.cwd == header.cwd
}

pub(super) fn history(input: Lookup) -> Result<Vec<Value>, Fault> {
    let missing = || unavailable("Saved conversation unavailable");
    let (_, store, header) = verified(input)?;
    let snapshot = store
        .catalog_history(&header.journal_id)
        .ok()
        .filter(|read| read_of(read, &header))
        .ok_or_else(missing)?;
    let message_count = snapshot.messages.len();
    let mut rows = conversation_messages_to_omp_transcript_with_timestamps(
        snapshot.messages,
        &snapshot.message_timestamps,
    );
    // Keep a recovered prefix readable, without allowing its receipts to authorize retirement.
    if snapshot.recovered_corrupt_tail {
        for row in &mut rows {
            if let Some(fields) = row.as_object_mut() {
                fields.remove("attribution");
            }
        }
    } else {
        // Checkpoints index the original messages. Refuse an inconsistent projection
        // so retirement cannot mistake a missing or shifted prompt for a notice.
        if rows.len() != message_count {
            return Err(missing());
        }
        for index in snapshot.continuation_inputs {
            let row = rows
                .get_mut(index)
                .filter(|row| row["role"] == "user")
                .ok_or_else(missing)?;
            row["attribution"] = json!("continuation");
        }
        for (index, row) in rows.iter_mut().enumerate() {
            // A fresh acceptance checkpoint binds a wake to exactly one row.
            // A pasted marker or an extra word stays protected.
            let expected = snapshot.mail_inputs.get(&index).and_then(|key| {
                let mail = snapshot.mail.get(key)?;
                let id = mail.details["id"].as_str()?;
                let body = mail.content.as_str()?;
                if !mail.wakes_turn()
                    || !mail.accepted
                    || key.strip_prefix("momo-mail:")? != crate::sha256_hex(id.as_bytes())
                {
                    return None;
                }
                if let Some(run) = id.strip_prefix("wake-").filter(|run| !run.is_empty()) {
                    use crate::agentctl::rules::mail::{Mail, mail_text};
                    let wake = Mail::wake(
                        run,
                        mail.details["fromTitle"].as_str()?,
                        "",
                        mail.details["text"].as_str()?,
                        0.,
                    );
                    return (mail.details["kind"] == "note"
                        && mail.details["from"] == "momo"
                        && mail.details.get("itemSession").is_none_or(|session| {
                            session
                                .as_str()
                                .and_then(|id| AdapterRegistry::journal_id(header.backend, id))
                                .as_ref()
                                == Some(&header.journal_id)
                        })
                        && body == mail_text(&wake))
                    .then(|| format!("[{key}]\n{body}"));
                }
                let session = mail.details["itemSession"].as_str()?;
                let request = id.strip_prefix("item-mail:")?;
                (request.len() == 64
                    && request
                        .bytes()
                        .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
                    && AdapterRegistry::journal_id(header.backend, session)? == header.journal_id
                    && crate::agentctl::service::wrap::parse_agent_message(body).is_some())
                .then(|| format!("[{key}]\n{body}"))
            });
            let dispatch = snapshot.dispatch_inputs.get(&index);
            let delivered = |body: &str| {
                expected.as_deref() == Some(body)
                    || snapshot.mail_inputs.get(&index).is_some_and(|head| {
                        crate::sidecar::accepted_report(body, head, &snapshot.mail)
                    })
                    || dispatch.is_some_and(|id| crate::agent::journal::dispatch_matches(id, body))
            };
            if row["role"] == "user"
                && let Some([block]) = row["content"].as_array().map(Vec::as_slice)
                && let Some(text) = block["text"].as_str()
                && (delivered(text)
                    || crate::sidecar::routed_assignment(text).is_some_and(delivered))
            {
                row["attribution"] = json!("agent");
            }
        }
    }
    Ok(rows)
}

/// Resolve only a registered bot's saved rows. A missing login prevents execution,
/// never proof that the conversation exists. Return a journal reference, not a launch handle.
/// The caller still verifies visibility, hidden aliases and deletion against the header it reads.
fn saved_bot_tail_ref(input: &Lookup, bot: &str) -> Result<String, Fault> {
    let missing = || unavailable("Saved conversation unavailable");
    let name = &input.session_ref;
    if !crate::schedules::rules::native_session_id(name) {
        return Err(missing());
    }
    let bots = input.scope.bots.records().ok_or_else(missing)?;
    let mut owners = bots.iter().filter(|record| record.has_session(name));
    let (Some(owner), None) = (owners.next(), owners.next()) else {
        return Err(missing());
    };
    if owner.id != bot {
        return Err(missing());
    }
    let journals = bot_chat_journals(&input.scope.profile, &owner.folder, name);
    let [saved] = journals.owned.as_slice() else {
        return Err(missing());
    };
    if journals.foreign {
        return Err(missing());
    }
    let id = saved.journal_id().ok_or_else(missing)?;
    Ok(journal_ref(saved.backend, &id))
}

/// `history` from the journal's end only, as the lane that reopens it will show it. A tab restored from the last run
/// names its session by the native id alone. With them the names a tab may hold this conversation by, never another one
/// that led to it.
pub(super) fn tail(input: Lookup) -> Result<(Vec<String>, Vec<Value>), Fault> {
    let missing = || unavailable("Saved conversation unavailable");
    let input = if input.session_ref.starts_with(JOURNAL) {
        input
    } else if let Some(bot) = &input.bot {
        Lookup {
            session_ref: saved_bot_tail_ref(&input, bot)?,
            ..input
        }
    } else {
        let handle = by_native_id(input.clone(), false)?.ok_or_else(missing)?;
        let id = handle.journal_id().ok_or_else(missing)?;
        Lookup {
            session_ref: journal_ref(handle.backend, &id),
            ..input
        }
    };
    let reference = input.session_ref.clone();
    let (_, store, header) = verified(input)?;
    let snapshot = store
        .catalog_tail(&header.journal_id)
        .ok()
        .filter(|read| read_of(read, &header))
        .ok_or_else(missing)?;
    let rows = super::tail::newest(crate::sidecar::stored_rows(
        conversation_messages_to_omp_transcript_with_timestamps(
            snapshot.messages,
            &snapshot.message_timestamps,
        ),
    ));
    let names = header_names(&store, &header);
    Ok((std::iter::once(reference).chain(names).collect(), rows))
}

pub(super) fn native_resume(input: Lookup) -> Result<Reply, Fault> {
    let (audience, store, header) = verified(input)?;
    Reply::json(&resume(&header, &audience.accounts).map(|handle| {
        let model = store
            .resume_model(&handle, handle.account_id())
            .or(header.model);
        json!({"backend":header.backend,"resumeHandle":handle,"model":model})
    }))
}

/// Page opens and paired hosts cannot claim a bot session through its raw ID.
pub(super) fn tab_resume(input: Lookup) -> Result<Option<ResumeHandle>, Fault> {
    if input.session_ref.starts_with(JOURNAL) {
        let (audience, _, header) = verified(input)?;
        return Ok(resume(&header, &audience.accounts));
    }
    by_native_id(input, false)
}

/// Without a backend-qualified reference, only one visible, owned journal may match.
fn by_native_id(input: Lookup, allow_bot: bool) -> Result<Option<ResumeHandle>, Fault> {
    let session = &input.session_ref;
    if !crate::schedules::rules::native_session_id(session) {
        return Err(unavailable("Invalid native session"));
    }
    let (audience, store) = Audience::load(input.scope)?;
    let mut found = None;
    for &backend in crate::agent::registry::DEFAULT_PREFERENCE_ORDER {
        if matches!(backend, BackendId::DirectApi(_)) != session.starts_with("direct:") {
            continue;
        }
        let Some(id) = AdapterRegistry::journal_id(backend, session) else {
            continue;
        };
        if let Some(header) = store
            .header(&id)
            .map_err(|_| unavailable("Unreadable native journal"))?
            && header.backend == backend
            && header.version == JOURNAL_FORMAT_VERSION
            && audience.native_visible(&header, |_, _| allow_bot)
            && let Some(handle) = resume(&header, &audience.accounts)
            && handle.native_id == *session
            && found.replace(handle).is_some()
        {
            return Err(unavailable("Ambiguous native session"));
        }
    }
    Ok(found)
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DeletedJournal {
    pub(super) journal_ref: String,
    #[serde(skip)]
    pub(super) native_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) pending_native_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) pending_journal_ref: Option<String>,
}

/// A promotion normally retires the old file. A missing file can also mean
/// another bot registered a new chat or wrote it on a different backend.
/// Check the registry in both directions before following the alias.
fn verified_pending_alias<'a>(
    store: &JournalStore,
    header: &'a JournalHeader,
) -> Option<(&'a str, String, String)> {
    let (pending, reference, id) = pending_alias(header)?;
    let profile = store.root().parent()?;
    let records = BotStorage::records_at(&profile.join("bots.json"))?;
    let mut owners = records.iter().filter(|bot| bot.has_session(pending));
    if let Some(owner) = owners.next() {
        let folder = header.cwd.as_deref()?.to_str()?;
        let confirmed = header.metadata.get("catalogNativeId")?;
        if owners.next().is_some()
            || !crate::agentctl::runtime::same_bot_cwd(folder, &owner.folder)
            || records
                .iter()
                .any(|bot| bot.id != owner.id && bot.has_session(confirmed))
        {
            return None;
        }
        let journals = bot_chat_journals(profile, folder, pending);
        if journals.foreign
            || journals
                .owned
                .iter()
                .any(|old| old.backend != header.backend)
        {
            return None;
        }
    }
    if let Some(old) = store.header(&id).ok()? {
        let folder = header.cwd.as_deref()?.to_str()?;
        if !bot_chat_header_matches(&old, header.backend, pending, folder)
            || old
                .metadata
                .get("accountId")
                .is_some_and(|account| header.metadata.get("accountId") != Some(account))
        {
            return None;
        }
    } else if !store
        .path_for(&id)
        .ok()?
        .symlink_metadata()
        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
    {
        // A link or unreadable header is not evidence of a retired file.
        return None;
    }
    Some((pending, reference, id))
}

/// A worker may have closed on the provisional id just as its CLI committed
/// the named journal. Only follow a unique, same-backend promotion whose native
/// id independently derives the journal filename.
pub(super) fn promoted_native(
    profile: &Path,
    backend: BackendId,
    pending: &str,
) -> Result<Option<String>, Fault> {
    Ok(promotion(profile, Some(backend), pending)?.map(|handle| handle.native_id))
}

pub(super) fn promotion(
    profile: &Path,
    expected: Option<BackendId>,
    pending: &str,
) -> Result<Option<ResumeHandle>, Fault> {
    let store = JournalStore::new(profile.join("agent-journals"));
    let mut found = None;
    for id in store.list_ids().map_err(Fault::io)? {
        let Ok(Some(header)) = store.header(&id) else {
            continue;
        };
        let backend = header.backend;
        if expected.is_some_and(|expected| expected != backend)
            || header
                .metadata
                .get("previousPendingId")
                .is_none_or(|old| old != pending)
            || verified_pending_alias(&store, &header).is_none()
        {
            continue;
        }
        let native = header
            .metadata
            .get("catalogNativeId")
            .filter(|native| {
                crate::schedules::rules::native_session_id(native)
                    && AdapterRegistry::journal_id(backend, native).as_ref() == Some(&id)
            })
            .ok_or_else(|| invalid_delete("Cannot verify promoted session owner"))?;
        let mut handle = ResumeHandle::new(backend, native);
        handle.cwd = header.cwd;
        if let Some(account) = header.metadata.get("accountId") {
            handle.set_account_id(account);
        }
        if found.replace(handle).is_some() {
            return Err(invalid_delete("Ambiguous promoted session owner"));
        }
    }
    Ok(found)
}

fn delete_with_aliases(
    store: &JournalStore,
    id: &str,
    backend: BackendId,
    source: JournalDeleteSource,
    requested: Option<&str>,
) -> Result<DeletedJournal, crate::agent::AgentError> {
    let header = store.delete_with_header(id, Some(backend), source)?;
    let native_id = header.as_ref().and_then(|header| match backend {
        BackendId::DirectApi(_) => Some(format_direct_resume_id(id)),
        _ => header
            .metadata
            .get("catalogNativeId")
            .filter(|native| AdapterRegistry::journal_id(backend, native).as_deref() == Some(id))
            .cloned(),
    });
    let pending = header
        .as_ref()
        .and_then(|header| verified_pending_alias(store, header))
        .map(|(native, reference, pending_id)| {
            store.delete_with_header(&pending_id, Some(backend), source)?;
            Ok::<_, crate::agent::AgentError>((native.to_owned(), reference))
        })
        .transpose()?;
    let (pending_native_id, pending_journal_ref) = pending.unzip();
    let deleted = DeletedJournal {
        journal_ref: journal_ref(backend, id),
        native_id,
        pending_native_id,
        pending_journal_ref,
    };
    if let Some(profile) = store.root().parent() {
        let mut ids = vec![deleted.journal_ref.clone()];
        ids.extend(deleted.pending_journal_ref.clone());
        for native in [
            requested,
            deleted.native_id.as_deref(),
            deleted.pending_native_id.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            ids.push(native.to_owned());
            ids.push(format!("{backend}:{native}"));
        }
        ids.sort_unstable();
        ids.dedup();
        crate::agent::prompt_history::forget_sessions(profile, &ids)?;
    }
    Ok(deleted)
}

pub(crate) fn delete_journal_id_with_aliases(
    store: &JournalStore,
    id: &str,
    backend: BackendId,
) -> Result<(), crate::agent::AgentError> {
    let deleted = delete_with_aliases(store, id, backend, JournalDeleteSource::Store, None)?;
    deleted.record(backend, None);
    Ok(())
}

impl DeletedJournal {
    pub(super) fn record(&self, backend: BackendId, requested: Option<&str>) {
        for reference in [Some(&self.journal_ref), self.pending_journal_ref.as_ref()]
            .into_iter()
            .flatten()
        {
            super::deleted::add_of(reference, None, None);
        }
        for native in [&self.native_id, &self.pending_native_id]
            .into_iter()
            .flatten()
        {
            if Some(native.as_str()) != requested {
                super::deleted::add_of(native, None, Some(backend));
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DeleteNative {
    pub(super) native_id: String,
    pub(super) profile_root: PathBuf,
    pub(super) target: DeleteOwner,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DeleteOwner {
    pub(super) backend: BackendId,
    resume_handle: DeleteHandle,
}

impl DeleteOwner {
    fn matches(&self, id: &str) -> bool {
        self.backend != BackendId::Omp
            && self.resume_handle.native_id == id
            && self.resume_handle.backend == self.backend
            && crate::schedules::rules::native_session_id(id)
    }

    pub(super) fn verified(id: &str, target: &Value) -> Option<Self> {
        serde_json::from_value::<Self>(target.clone())
            .ok()
            .filter(|owner| owner.matches(id))
    }
}

// Extra fields on the live handle are irrelevant to deletion.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeleteHandle {
    backend: BackendId,
    native_id: String,
}

fn invalid_delete(message: impl ToString) -> Fault {
    Fault::new("invalid_session_path", message.to_string())
}

pub(super) fn delete_native(input: DeleteNative) -> Result<DeletedJournal, Fault> {
    let owner = input.target;
    let backend = owner.backend;
    if !owner.matches(&input.native_id) {
        return Err(invalid_delete("Cannot verify native session owner"));
    }
    let id = AdapterRegistry::journal_id(backend, &input.native_id)
        .filter(|id| validate_journal_id(id).ok() == Some(id))
        .ok_or_else(|| invalid_delete("Invalid native journal id"))?;
    if !input.profile_root.is_absolute() {
        return Err(invalid_delete("Invalid profile root"));
    }
    let profile_root = PathBuf::from(momo_base::git::read::native(
        &input.profile_root.to_string_lossy(),
    ));
    match std::fs::symlink_metadata(&profile_root) {
        Ok(meta) if !meta.is_dir() || meta.is_symlink() => {
            return Err(invalid_delete("Invalid profile root"));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(DeletedJournal {
                journal_ref: journal_ref(backend, &id),
                ..Default::default()
            });
        }
        Err(error) => return Err(Fault::io(error)),
    }
    // Resolve ancestor aliases (e.g. macOS /var), keeping the profile entry itself fixed.
    let profile = match (profile_root.parent(), profile_root.file_name()) {
        (Some(parent), Some(name)) => parent.canonicalize().map_err(Fault::io)?.join(name),
        _ => profile_root.canonicalize().map_err(Fault::io)?,
    };
    let store = JournalStore::new(profile.join("agent-journals"));
    delete_with_aliases(
        &store,
        &id,
        backend,
        JournalDeleteSource::NativeSession,
        Some(&input.native_id),
    )
    .map_err(|error| match error {
        crate::agent::AgentError::InvalidSpec { .. } => invalid_delete(error),
        _ => Fault::io(error),
    })
}

#[derive(Deserialize)]
pub(super) struct Edit {
    #[serde(flatten)]
    lookup: Lookup,
    #[serde(flatten)]
    action: EditAction,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
enum EditAction {
    Rename { title: String },
    Delete,
}

pub(super) fn edit(Edit { lookup, action }: Edit) -> Result<(), Fault> {
    let (_, store, header) = verified(lookup)?;
    match action {
        EditAction::Rename { title } if !title.trim().is_empty() && title.len() <= 4096 => store
            .set_catalog_title(&header.journal_id, header.backend, title.trim())
            .map_err(|_| unavailable("Journal rename failed")),
        EditAction::Rename { .. } => Err(unavailable("Invalid session title")),
        EditAction::Delete => {
            delete_journal_id_with_aliases(&store, &header.journal_id, header.backend)
                .map_err(|_| unavailable("Journal deletion failed"))
        }
    }
}

#[derive(Deserialize)]
pub(super) struct AgentRows {
    #[serde(flatten)]
    scope: Scope,
    #[serde(flatten)]
    filter: AgentFilter,
}

pub(super) fn agent_rows(AgentRows { scope, filter }: AgentRows) -> Result<Vec<Value>, Fault> {
    let profile = scope.profile.clone();
    let (audience, store) = Audience::load(scope)?;
    let native = native_rows(&profile, &audience, &store, Some(&filter));
    Ok(native.rows.into_values().collect())
}

pub(super) fn register(registry: &mut Registry) {
    registry.add("sessions.deleteNativeJournal", |call| {
        Box::pin(super::blocking(move || {
            let input = call
                .params()
                .map_err(|_| invalid_delete("Invalid native session owner or profile"))?;
            Reply::json(&delete_native(input)?)
        }))
    });
    registry.add("sessions.wakeResume", |call| {
        Box::pin(super::blocking(move || {
            Reply::json(&by_native_id(call.params()?, true)?)
        }))
    });
    registry.add("sessions.editNativeJournal", |call| {
        Box::pin(super::blocking(move || {
            edit(call.params()?)?;
            Reply::json(&Value::Null)
        }))
    });
    registry.add("sessions.agentNativeRows", |call| {
        Box::pin(super::blocking(move || {
            Reply::json(&agent_rows(call.params()?)?)
        }))
    });
    registry.add("sessions.ownerCatalog", |call| {
        Box::pin(super::blocking(move || list(call.params()?)))
    });
    registry.add("sessions.nativeHistory", |call| {
        Box::pin(super::blocking(move || {
            Reply::json(&history(call.params()?)?)
        }))
    });
    registry.add("sessions.nativeResume", |call| {
        Box::pin(super::blocking(move || native_resume(call.params()?)))
    });
}

/// A saved conversation that says its own native id; its reference.
#[cfg(test)]
pub(super) fn saved_for_test(profile: &Path, backend: BackendId, native: &str) -> String {
    use crate::agent::backends::direct_api::ConversationMessage;
    use crate::agent::journal::{JournalEntry, cli_journal_id};
    let store = JournalStore::new(profile.join("agent-journals"));
    let id = cli_journal_id(backend, native);
    let mut header = JournalHeader::new(&id, backend);
    header.cwd = Some(profile.to_owned());
    header
        .metadata
        .insert("catalogNativeId".into(), native.into());
    store.create_new(&header).unwrap();
    let said = JournalEntry::Message {
        seq: 1,
        timestamp_ms: 1,
        message: ConversationMessage::user(native),
    };
    store.append_entry(&id, &said).unwrap();
    journal_ref(backend, &id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::backends::direct_api::ConversationMessage;
    use crate::agent::journal::{JournalEntry, cli_journal_id};
    use crate::agent::types::{DirectApiProvider, ProviderCliKind};

    fn scope(root: &Path) -> Value {
        json!({"profile":root,"bots":{"root":root.join("bots"),"file":root.join("bots.json")}})
    }

    fn read(root: &Path, stock: Value, lanes: Value) -> Value {
        let mut params = scope(root);
        params["device"] = json!("test-host");
        params["stock"] = stock;
        params["lanes"] = lanes;
        serde_json::from_str(
            list(serde_json::from_value(params).unwrap())
                .unwrap()
                .result
                .get(),
        )
        .unwrap()
    }

    fn journal(root: &Path, backend: BackendId, id: &str) -> JournalStore {
        let store = JournalStore::new(root.join("agent-journals"));
        let mut header = JournalHeader::new(id, backend);
        header.cwd = Some(root.to_owned());
        store.create_new(&header).unwrap();
        store
    }

    fn message(store: &JournalStore, id: &str) {
        store
            .append_entry(
                id,
                &JournalEntry::Message {
                    seq: 1,
                    timestamp_ms: 1,
                    message: ConversationMessage::user(
                        "Synthetic headline\nprivate fixture detail",
                    ),
                },
            )
            .unwrap();
    }

    #[test]
    fn worker_history_trusts_the_accepted_report_batch_but_not_a_persons_copy() {
        use crate::agentctl::service::{text::saved_transcript_ending, types::AgentMessage};

        for copy in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let reference = crate::sidecar::test_report_batch(dir.path(), copy);
            // The lane fixture's folder is a POSIX path, which Windows rightly refuses to list.
            let store = JournalStore::new(dir.path().join("agent-journals"));
            let header = referenced_header(&store, &reference).unwrap();
            store
                .move_catalog_cwd(
                    &header.journal_id,
                    header.backend,
                    header.cwd.as_deref().unwrap(),
                    dir.path(),
                )
                .unwrap();
            let mut query = scope(dir.path());
            query["sessionRef"] = json!(reference);
            let rows = history(serde_json::from_value(query).unwrap()).unwrap();
            let messages: Vec<AgentMessage> = serde_json::from_value(json!(rows)).unwrap();
            assert_eq!(messages[0].attribution.as_deref(), Some("agent"));
            assert_eq!(saved_transcript_ending(&messages).person_prompted, copy);
        }
    }

    #[test]
    fn worker_history_requires_exact_accepted_item_or_schedule_mail_before_retirement() {
        use crate::agent::journal::{SessionMail, TurnCheckpoint};
        use crate::agentctl::service::{
            text::saved_transcript_ending, types::AgentMessage, wrap::wrap_agent_message,
        };

        let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
        let journal_id = cli_journal_id(backend, "worker");
        let id = format!("item-mail:{}", crate::sha256_hex(b"request"));
        let key = format!("momo-mail:{}", crate::sha256_hex(id.as_bytes()));
        let body = wrap_agent_message("Continue", "Ada", Some("opener"));
        let prompt = format!("[{key}]\n{body}");
        let mail = SessionMail {
            key: key.clone(),
            details: json!({"id":id, "itemSession":"worker"}),
            content: json!(body),
            wake: true,
            folded: false,
            timestamp: 1,
            accepted: false,
        };
        let ending = |receipt: Option<&SessionMail>, turn: &str, text: &str, typed: bool| {
            let dir = tempfile::tempdir().unwrap();
            let store = journal(dir.path(), backend, &journal_id);
            if let Some(mail) = receipt {
                store.append_mail(&journal_id, mail).unwrap();
            }
            let append = |entry| store.append_entry(&journal_id, &entry).unwrap();
            let message = |seq, message| {
                append(JournalEntry::Message {
                    seq,
                    timestamp_ms: seq,
                    message,
                })
            };
            message(2, ConversationMessage::user(text));
            append(JournalEntry::Checkpoint {
                seq: 3,
                timestamp_ms: 3,
                message_count: 1,
                total_usage: Default::default(),
                turn: Some(TurnCheckpoint::InputAccepted {
                    message_index: 0,
                    turn_id: Some(turn.into()),
                    turn_gen: Some(1),
                }),
            });
            if typed {
                message(4, ConversationMessage::user("Keep my work."));
            }
            message(5, ConversationMessage::assistant("Result: ok"));
            let mut query = scope(dir.path());
            query["sessionRef"] = json!(journal_ref(backend, &journal_id));
            let rows = history(serde_json::from_value(query).unwrap()).unwrap();
            let messages: Vec<AgentMessage> = serde_json::from_value(json!(rows)).unwrap();
            saved_transcript_ending(&messages)
        };
        // A routine delivers a waking Note, independently of any item binding.
        use crate::agentctl::rules::mail::{Mail, mail_details, mail_text};
        let note = Mail::wake("run", "Daily", "", "Check", 1.);
        let wake_key = format!("momo-mail:{}", crate::sha256_hex(note.id.as_bytes()));
        let wake_body = mail_text(&note);
        let wake = format!("[{wake_key}]\n{wake_body}");
        let mut receipt = SessionMail {
            key: wake_key.clone(),
            content: json!(wake_body),
            details: mail_details(&note),
            ..mail.clone()
        };
        receipt.details["wakeScope"] = json!("none");
        let scheduled =
            |mail: &SessionMail| ending(Some(mail), &wake_key, &wake, false).person_prompted;
        assert!(!scheduled(&receipt));
        assert!(ending(None, &wake_key, &wake, false).person_prompted);
        assert!(ending(Some(&receipt), "turn", &wake, false).person_prompted);
        assert!(ending(Some(&receipt), &wake_key, &format!("{wake} extra"), false).person_prompted);
        assert!(ending(Some(&receipt), &wake_key, &wake, true).person_prompted);
        let mut other = receipt.clone();
        other.details["from"] = json!("someone");
        assert!(scheduled(&other));
        other = receipt.clone();
        other.details["itemSession"] = json!("another");
        assert!(scheduled(&other));
        other = receipt.clone();
        other.details["text"] = json!("changed");
        assert!(scheduled(&other));
        other = receipt.clone();
        other.details["id"] = json!("wake-other");
        assert!(scheduled(&other));
        other = receipt.clone();
        other.wake = false;
        assert!(scheduled(&other));
        other = receipt.clone();
        other.accepted = true;
        assert!(scheduled(&other));
        let done = ending(Some(&mail), &key, &prompt, false);
        assert!(done.replied);
        assert!(!done.person_prompted);
        let routed = format!(
            "{prompt}\n\n<momo-bot-note>\n<momo-routed-skills>[\"review\"]</momo-routed-skills>\n</momo-bot-note>"
        );
        assert!(!ending(Some(&mail), &key, &routed, false).person_prompted);
        assert!(ending(None, &key, &routed, false).person_prompted);
        assert!(ending(Some(&mail), "turn-2", &routed, false).person_prompted);
        assert!(ending(Some(&mail), &key, &format!("{routed} "), false).person_prompted);
        let mut other = mail.clone();
        other.details["itemSession"] = json!("another");
        assert!(ending(Some(&other), &key, &prompt, false).person_prompted);
        other.details = json!({"id":"item-mail:another", "itemSession":"worker"});
        assert!(ending(Some(&other), &key, &prompt, false).person_prompted);
        assert!(ending(Some(&mail), &key, &prompt, true).person_prompted);
        assert!(ending(None, &key, &prompt, false).person_prompted);
        assert!(ending(Some(&mail), "turn-2", &prompt, false).person_prompted);
        assert!(ending(Some(&mail), &key, &format!("{prompt} extra"), false).person_prompted);
        let already_accepted = SessionMail {
            accepted: true,
            ..mail.clone()
        };
        assert!(ending(Some(&already_accepted), &key, &prompt, false).person_prompted);
        let passive = SessionMail {
            wake: false,
            ..mail
        };
        assert!(ending(Some(&passive), &key, &prompt, false).person_prompted);
    }

    #[test]
    fn worker_history_distinguishes_recorded_continuations_from_typed_text() {
        use crate::agent::backends::direct_api::RecordedToolCall;
        use crate::agent::journal::{
            QUOTA_TURN_PROMPT, RESTART_TURN_MARKER, RESTART_TURN_PROMPT, RETRY_TURN_MARKER,
            RETRY_TURN_PROMPT, TurnCheckpoint,
        };
        use crate::agentctl::service::{text::saved_transcript_ending, types::AgentMessage};

        let restart = format!("{RESTART_TURN_MARKER}{RESTART_TURN_PROMPT}");
        let retry = format!("{RETRY_TURN_MARKER}{RETRY_TURN_PROMPT}");
        let quota = QUOTA_TURN_PROMPT.to_owned();
        let assignment = "<momo-agent-message from=\"Ada\">\nWork\n\n[momo dispatch d1: report with momo_report, dispatch \"d1\"]\n</momo-agent-message>";
        let note = "\n\n<momo-bot-note>\n<momo-routed-skills>[\"review\"]</momo-routed-skills>\n</momo-bot-note>";
        let routed = format!("{assignment}{note}");
        let requested = routed.replace(
            "\n</momo-agent-message>",
            "\n[momo request follow-up]\n</momo-agent-message>",
        );
        let batched = format!("{assignment}\n\n{assignment}{note}");
        let dispatch = crate::agent::journal::dispatch_turn_id(assignment);
        let batch_id =
            crate::agent::journal::dispatch_turn_id(&format!("{assignment}\n\n{assignment}"));
        let repeated = format!("{dispatch}:2");
        let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
        let ending = |text: &str, turn: Option<&str>, typed_after: bool| {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let store = journal(root, backend, "worker");
            let append = |entry| store.append_entry("worker", &entry).unwrap();
            let message = |seq, message| {
                append(JournalEntry::Message {
                    seq,
                    timestamp_ms: seq,
                    message,
                })
            };
            message(1, ConversationMessage::user(assignment));
            append(JournalEntry::Checkpoint {
                seq: 2,
                timestamp_ms: 2,
                message_count: 1,
                total_usage: Default::default(),
                turn: Some(TurnCheckpoint::InputAccepted {
                    message_index: 0,
                    turn_id: Some(dispatch.clone()),
                    turn_gen: Some(1),
                }),
            });
            message(
                3,
                ConversationMessage::assistant_with_tools(
                    "",
                    vec![RecordedToolCall {
                        call_id: "call".into(),
                        name: "read".into(),
                        arguments: json!({}),
                    }],
                ),
            );
            message(
                4,
                ConversationMessage::tool_result("call", "read", "done", false),
            );
            message(5, ConversationMessage::assistant(""));
            message(6, ConversationMessage::user(text));
            if let Some(id) = turn {
                append(JournalEntry::Checkpoint {
                    seq: 7,
                    timestamp_ms: 7,
                    message_count: 5,
                    total_usage: Default::default(),
                    turn: Some(TurnCheckpoint::InputAccepted {
                        message_index: 4,
                        turn_id: Some(id.into()),
                        turn_gen: Some(2),
                    }),
                });
            }
            if typed_after {
                message(8, ConversationMessage::user("Please keep my work."));
            }
            let mut query = scope(root);
            query["sessionRef"] = json!(journal_ref(backend, "worker"));
            let rows = history(serde_json::from_value(query).unwrap()).unwrap();
            if turn == Some("momo-restart-turn:19") && text == restart && typed_after {
                assert_eq!(rows.len(), 6);
                assert_eq!(rows[0]["attribution"], "agent");
                assert_eq!(rows[1]["content"][0]["type"], "toolCall");
                assert_eq!(rows[2]["role"], "toolResult");
                assert_eq!(rows[3]["content"], json!([]));
                assert_eq!(rows[4]["content"][0]["text"], restart);
                assert_eq!(rows[4]["attribution"], "continuation");
                assert_eq!(rows[5]["content"][0]["text"], "Please keep my work.");
                assert!(
                    rows.iter()
                        .enumerate()
                        .all(|(i, row)| matches!(i, 0 | 4) || row.get("attribution").is_none())
                );
            }
            let messages: Vec<AgentMessage> = serde_json::from_value(json!(rows)).unwrap();
            saved_transcript_ending(&messages)
        };
        for (text, turn) in [
            (&restart, "momo-restart-turn:19"),
            (&retry, "momo-retry-turn:18"),
            (&quota, "momo-quota-turn:4"),
            (&routed, dispatch.as_str()),
            (&routed, repeated.as_str()),
            (&batched, batch_id.as_str()),
        ] {
            let resumed = ending(text, Some(turn), false);
            assert!(!resumed.person_prompted, "{turn}");
            assert!(!resumed.replied);
            assert!(ending(text, Some(turn), true).person_prompted);
        }
        for (text, turn) in [
            (assignment, Some("turn-2")),
            (&routed, Some("turn-2")),
            (&batched, Some("turn-2")),
            (&requested, Some(dispatch.as_str())),
            (restart.as_str(), None),
            (&restart, Some("turn-2")),
            (&restart, Some("momo-retry-turn:2")),
            (&quota, Some("turn-2")),
            (&format!("{restart} extra"), Some("momo-restart-turn:19")),
            (
                &format!("{assignment}\nKeep this\n{assignment}{note}"),
                Some("turn-2"),
            ),
            ("Please keep this.", Some("momo-restart-turn:19")),
            (&format!("Keep this{note}"), Some("turn-2")),
            (&format!("{assignment}\nKeep this{note}"), Some("turn-2")),
            (&format!("{assignment}{note} extra"), Some("turn-2")),
            // A request marker pasted into a regular turn is not a delivery receipt.
            (&requested, Some("turn-2")),
            (
                &requested.replace("follow-up]", "follow-up] extra"),
                Some("turn-2"),
            ),
            (
                &requested.replace("[momo request", "Keep this\n[momo request"),
                Some("turn-2"),
            ),
        ] {
            assert!(ending(text, turn, false).person_prompted, "{text}");
        }
    }

    #[test]
    fn native_history_survives_unavailable_stock_and_requires_a_real_journal() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let backend = BackendId::DirectApi(DirectApiProvider::Anthropic);
        let store = journal(root, backend, "first");
        assert_eq!(read(root, Value::Null, json!([]))["sessions"], json!([]));
        message(&store, "first");
        let catalog = read(root, Value::Null, json!([]));
        assert_eq!(
            catalog["sources"],
            json!({"stock":false,"live":true,"native":true})
        );
        let row = &catalog["sessions"][0];
        assert_eq!(row["sessionRef"], "momo-journal:anthropic:first");
        assert_eq!(row["historyOnly"], true);
        assert_eq!(row["title"], "Synthetic headline");
        assert_eq!(row["firstMessage"], "");
        assert!(!catalog.to_string().contains("private fixture detail"));
        let mut query = scope(root);
        query["sessionRef"] = row["sessionRef"].clone();
        let messages = history(serde_json::from_value(query.clone()).unwrap()).unwrap();
        assert_eq!(messages[0]["role"], "user");
        query["sessionRef"] = json!("momo-journal:../other");
        assert!(history(serde_json::from_value(query).unwrap()).is_err());
    }

    #[test]
    fn indexed_native_search_rechecks_scope_aliases_and_refreshes_on_append() {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path();
        let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
        let id = cli_journal_id(backend, "fixture");
        let store = JournalStore::new(profile.join("agent-journals"));
        let mut header = JournalHeader::new(&id, backend);
        header.cwd = Some(profile.to_owned());
        header
            .metadata
            .insert("catalogNativeId".into(), "fixture".into());
        store.create_new(&header).unwrap();
        message(&store, &id);
        let path = journal_ref(backend, &id);
        let search = |q: &str, hidden: Vec<String>, here: bool| {
            search_visible(
                profile.to_owned(),
                scope(profile)["bots"].clone(),
                hidden,
                q,
                |_| here,
            )
            .unwrap()
        };
        assert!(search("기화", vec![], true).is_empty());
        store
            .append_entry(
                &id,
                &JournalEntry::Message {
                    seq: 2,
                    timestamp_ms: 2,
                    message: ConversationMessage::user("동기화 오류 수정 완료"),
                },
            )
            .unwrap();
        for _ in 0..2 {
            let hits = search("기화 오류", vec![], true);
            assert_eq!(hits.len(), 1, "{hits:?}");
            assert_eq!(hits[0]["path"], path);
            assert_eq!(hits[0]["read"]["before"], "2");
        }
        assert!(search("기화", vec![path], true).is_empty());
        assert!(search("기화", vec!["fixture".into()], true).is_empty());
        assert!(search("기화", vec![], false).is_empty());
    }

    #[test]
    fn agent_list_includes_only_registered_antigravity_home_and_ordinary_journals() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let backend = BackendId::ProviderCli(ProviderCliKind::Antigravity);
        let store = JournalStore::new(root.join("agent-journals"));
        let folder = root.join("bots").join("게임즈");
        std::fs::create_dir_all(&folder).unwrap();
        let handle = ResumeHandle::new(backend, "home-thread");
        let home = handle.journal_id().unwrap();
        let reference = journal_ref(backend, &home);
        std::fs::write(
            root.join("bots.json"),
            json!([{"id":"games","name":"게임즈","folder":folder,"home":handle.native_id,"homeHandle":handle}]).to_string(),
        ).unwrap();
        for (id, cwd) in [
            ("home-thread", folder.as_path()),
            ("side-chat", folder.as_path()),
            ("regular", root),
        ] {
            let journal = cli_journal_id(backend, id);
            let mut header = JournalHeader::new(&journal, backend);
            // CliTranscriptJournal keeps the launch spelling. Canonicalizing just the journal
            // expands the Windows runner's 8.3 temp path and breaks the lexical Home check.
            header.cwd = Some(cwd.to_owned());
            header.metadata.insert("catalogNativeId".into(), id.into());
            store.create_new(&header).unwrap();
            message(&store, &journal);
        }
        let rows = |hidden: Value| {
            let mut params = scope(root);
            params["hidden"] = hidden;
            params["held"] = json!([handle.native_id]);
            agent_rows(serde_json::from_value(params).unwrap()).unwrap()
        };
        let listed = rows(json!([]));
        assert_eq!(listed.len(), 2, "{listed:?}");
        let bot = listed.iter().find(|row| row["path"] == reference).unwrap();
        assert_eq!(bot["botChatId"], "games");
        assert_eq!(bot["cwd"], json!(folder));
        assert_eq!(bot["heldOnHost"], true);
        assert!(!bot.to_string().contains(&handle.native_id));
        assert_eq!(bot["title"], "게임즈 home chat");
        assert!(listed.iter().any(|row| row["path"] == journal_ref(backend, &cli_journal_id(backend, "regular"))));
        for id in [&handle.native_id, &reference] {
            let hidden = rows(json!([id]));
            let bot = hidden.iter().find(|row| row["path"] == reference).unwrap();
            assert_eq!(bot["agentHidden"], true);
            assert!(bot["title"].is_null());
            assert!(agent_journal_hidden(
                root,
                std::slice::from_ref(id),
                &handle
            ));
        }
        // A listing grants neither history nor generic resume for the bot.
        let mut query = scope(root);
        query["sessionRef"] = json!(reference);
        assert!(history(serde_json::from_value(query.clone()).unwrap()).is_err());
        assert!(tab_resume(serde_json::from_value(query).unwrap()).is_err());
        assert_eq!(
            read(root, Value::Null, json!([]))["sessions"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn antigravity_first_prompt_without_provider_id_survives_error_restart_and_automatic_title() {
        use crate::agent::journal::{
            CliTranscriptJournal, TurnCheckpointOutcome, new_pending_handle,
        };
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let backend = BackendId::ProviderCli(ProviderCliKind::Antigravity);
        let store = std::sync::Arc::new(JournalStore::new(root.join("agent-journals")));
        let handle = new_pending_handle(backend).unwrap();
        let journal_id = handle.journal_id().unwrap();
        let mut recorder = CliTranscriptJournal::new(
            backend,
            root.into(),
            None,
            Some(store.clone()),
            Some(&handle.native_id),
        );
        let mut lane = json!({"ownerRef":"momo-live:qa","journalId":journal_id,"backend":backend,"cwd":root,"kind":"agent","status":"running","stamp":1});
        let only = |lanes: Value| {
            let catalog = read(root, Value::Null, lanes);
            let rows = catalog["sessions"].as_array().unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0]["firstMessage"], "");
            assert_eq!(rows[0]["sessionRef"], "momo-live:qa");
            rows[0].clone()
        };
        assert_eq!(only(json!([lane]))["path"], "momo-live:qa");
        recorder
            .record_user("QA catalog visibility", &[], None, Some(1))
            .unwrap();
        assert_eq!(only(json!([lane]))["title"], "QA catalog visibility");
        recorder
            .record_not_sent(
                "Synthetic auth error",
                TurnCheckpointOutcome::Error,
                Some(1),
            )
            .unwrap();
        lane["status"] = json!("ready");
        let saved_path = format!("{JOURNAL}{backend}:{journal_id}");
        assert_eq!(only(json!([lane]))["path"], saved_path);
        let closed = only(json!([]));
        assert_eq!(closed["title"], "QA catalog visibility");
        assert_eq!(closed["historyOnly"], true);
        store
            .set_catalog_title(&journal_id, backend, "Generated title")
            .unwrap();
        lane["title"] = json!("QA catalog visibility");
        assert_eq!(only(json!([lane]))["title"], "Generated title");
        assert_eq!(only(json!([]))["title"], "Generated title");
        // When the provider eventually names the same conversation, the copy and old journal can coexist.
        recorder
            .record_user("Second synthetic prompt", &[], None, Some(2))
            .unwrap();
        recorder.bind_native_id("confirmed-thread").unwrap();
        assert_eq!(only(json!([lane]))["title"], "Generated title");
        lane["journalId"] = json!(cli_journal_id(backend, "confirmed-thread"));
        let confirmed = only(json!([lane]));
        assert_ne!(confirmed["path"], saved_path);
        assert_eq!(confirmed["title"], "Generated title");
        // Hiding a pending conversation protects both references after the provider confirms its id.
        let (audience, _) = Audience::load(serde_json::from_value(scope(root)).unwrap()).unwrap();
        for hidden in [saved_path, handle.native_id] {
            let filter = AgentFilter {
                hidden: vec![hidden.clone()],
                held: HashSet::new(),
                search: None,
            };
            let found = native_rows(root, &audience, &store, Some(&filter));
            let row = &found.rows[confirmed["path"].as_str().unwrap()];
            assert_eq!(row["agentHidden"], true);
            assert_eq!(row["title"], Value::Null);
            let mut query = scope(root);
            query["sessionRef"] = confirmed["path"].clone();
            query["hidden"] = json!([hidden]);
            assert!(history(serde_json::from_value(query).unwrap()).is_err());
        }
        recorder
            .record_not_sent("Synthetic cancel", TurnCheckpointOutcome::Aborted, Some(2))
            .unwrap();
        assert_eq!(only(json!([]))["path"], confirmed["path"]);
    }

    #[test]
    fn a_model_handoff_keeps_one_row_and_the_first_ref_after_close() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let a = BackendId::ProviderCli(ProviderCliKind::Codex);
        let b = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
        let old = cli_journal_id(a, "old");
        message(&journal(root, a, &old), &old);
        let mut lane = json!({"ownerRef":"momo-live:one","tabId":"same","cwd":root,"kind":"agent",
            "backend":a,"sessionPath":"old","stamp":0,"status":"ready"});
        let first = read(root, json!([]), json!([lane]));
        let id = &first["sessions"][0]["sessionRef"];
        let other = cli_journal_id(a, "unrelated");
        message(&journal(root, a, &other), &other);
        lane["backend"] = json!(b);
        lane["sessionPath"] = Value::Null;
        lane["continuedFrom"] = json!([journal_ref(a, &old)]);
        assert_eq!(
            read(root, json!([]), json!([lane]))["sessions"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        // Another switch completes before the intermediate journal was listed.
        let middle = cli_journal_id(a, "middle");
        message(&journal(root, a, &middle), &middle);
        lane["continuedFrom"] = json!([journal_ref(a, &old), journal_ref(a, &middle)]);
        let new = cli_journal_id(b, "new");
        message(&journal(root, b, &new), &new);
        lane["sessionPath"] = json!("new");
        for lanes in [json!([lane]), json!([])] {
            let answer = read(root, json!([]), lanes);
            let rows = answer["sessions"].as_array().unwrap();
            assert_eq!(rows.len(), 2, "{rows:?}");
            assert!(
                rows.iter()
                    .any(|row| row["path"] == journal_ref(b, &new) && &row["sessionRef"] == id)
            );
            assert!(rows.iter().any(|row| row["path"] == journal_ref(a, &other)));
        }
    }

    /// What an open is told without the list is what the list itself says of the same reference.
    #[test]
    fn an_open_is_settled_as_the_list_says_without_the_list() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
        let other = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
        let save = |backend, native: &str| {
            let id = cli_journal_id(backend, native);
            message(&journal(root, backend, &id), &id);
            journal_ref(backend, &id)
        };
        let ask = |reference: &str, lanes: Value| {
            let mut params = scope(root);
            params["device"] = json!("test-host");
            params["lanes"] = lanes;
            params["sessionRef"] = json!(reference);
            json!(opened(serde_json::from_value(params).unwrap()).unwrap())
        };
        let listed = |reference: &str, lanes: Value| {
            let answer = read(root, json!([]), lanes);
            let row = answer["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["sessionRef"] == reference || row["path"] == reference);
            row.map_or(Value::Null, |row| {
                let mut told = json!({"path":row["path"]});
                for key in ["liveRef", "ownerTabId"] {
                    if !row[key].is_null() {
                        told[key] = row[key].clone();
                    }
                }
                told
            })
        };
        // Asked first, so what the list then keeps has no part in the answer.
        let same = |reference: &str, lanes: Value| {
            let told = ask(reference, lanes.clone());
            assert_eq!(told, listed(reference, lanes.clone()), "{reference}");
            assert_eq!(told, ask(reference, lanes), "{reference}");
            told
        };
        let plain = save(backend, "plain");
        assert_eq!(same(&plain, json!([])), json!({"path":plain}));

        // A conversation that began in a tab keeps that tab's reference after it closed.
        let mut lane = json!({"ownerRef":"momo-live:one","tabId":"tab","cwd":root,"kind":"agent",
            "backend":backend,"stamp":0,"status":"ready"});
        let live = |path: &str| json!({"path":path,"liveRef":"momo-live:one","ownerTabId":"tab"});
        assert_eq!(same("momo-live:one", json!([lane])), live("momo-live:one"));
        let started = save(backend, "started");
        lane["sessionPath"] = json!("started");
        for reference in ["momo-live:one", &started] {
            assert_eq!(same(reference, json!([lane])), live(&started));
        }
        for reference in ["momo-live:one", &started] {
            assert_eq!(same(reference, json!([])), json!({"path":started}));
        }

        // A model handoff goes on in another journal: the old one names no conversation of its own.
        lane["backend"] = json!(other);
        lane["continuedFrom"] = json!([started]);
        lane["sessionPath"] = json!("handed");
        let handed = save(other, "handed");
        assert_eq!(same("momo-live:one", json!([lane])), live(&handed));
        assert_eq!(same("momo-live:one", json!([])), json!({"path":handed}));
        assert_eq!(same(&started, json!([])), Value::Null);

        // Two lanes under one name, or a journal its lane has not confirmed: the list settles those.
        let mut twin = lane.clone();
        twin["ownerRef"] = json!("momo-live:two");
        assert_eq!(ask(&handed, json!([lane, twin])), Value::Null);
        lane["sessionPath"] = json!("unsaved");
        assert_eq!(ask("momo-live:one", json!([lane])), Value::Null);

        // A worker's journal is no session of the owner's, whichever way it is asked for.
        std::fs::write(
            root.join("paired-item-opens.json"),
            json!([{"peer":"p","tab":"t","item":"i","generation":1,"effectKey":"e","opened":true,
                "confirmed":true,"session":"plain"}])
            .to_string(),
        )
        .unwrap();
        lane["sessionPath"] = json!("plain");
        lane["backend"] = json!(backend);
        assert_eq!(same(&plain, json!([lane])), Value::Null);
        assert_eq!(same(&plain, json!([])), Value::Null);
        assert_eq!(same("momo-live:gone", json!([])), Value::Null);
        assert_eq!(same("momo-journal:codex:absent", json!([])), Value::Null);
    }

    /// The conversation a closed tab went on in keeps the first one's reference, also for the first ask of a run.
    #[test]
    fn a_continued_conversation_opens_by_its_first_reference_before_any_list() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
        let save = |native: &str| {
            let id = cli_journal_id(backend, native);
            message(&journal(root, backend, &id), &id);
            journal_ref(backend, &id)
        };
        let (old, new) = (save("old"), save("new"));
        std::fs::write(
            root.join("owner-session-refs.json"),
            json!({&old: format!("{CONTINUED}{new}"), &new: old}).to_string(),
        )
        .unwrap();
        let mut params = scope(root);
        params["device"] = json!("test-host");
        params["lanes"] = json!([]);
        params["sessionRef"] = json!(old);
        let told = opened(serde_json::from_value(params).unwrap()).unwrap();
        assert_eq!(json!(told), json!({"path":new}));
        let answer = read(root, json!([]), json!([]));
        assert_eq!(answer["sessions"].as_array().unwrap().len(), 1);
        assert_eq!(answer["sessions"][0]["path"], new);
        assert_eq!(answer["sessions"][0]["sessionRef"], old);
    }

    #[test]
    fn a_missing_login_only_allows_a_read_of_the_registered_bots_own_saved_chat() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let folder = root.join("bots").join("ada");
        let other = root.join("bots").join("bob");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let store = JournalStore::new(root.join("agent-journals"));
        let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
        let save = |backend, name: &str, cwd: &Path| {
            let id = cli_journal_id(backend, name);
            let mut header = JournalHeader::new(&id, backend);
            header.cwd = Some(cwd.to_owned());
            header.metadata.insert("accountId".into(), "removed".into());
            header
                .metadata
                .insert("catalogNativeId".into(), name.into());
            store.create_new(&header).unwrap();
            message(&store, &id);
            journal_ref(backend, &id)
        };
        let home = "unregistered-home";
        let reference = save(backend, home, &folder);
        save(backend, "stray", &folder);
        save(backend, "wrong-folder", &other);
        save(backend, "shared", &folder);
        save(backend, "ambiguous", &folder);
        save(
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            "ambiguous",
            &folder,
        );
        save(backend, "outside", root);
        std::fs::write(
            root.join("bots.json"),
            json!([
                {"id":"bob","name":"Bob","folder":other,"sessions":["shared"]},
                {"id":"ada","name":"Ada","folder":folder,"home":home,
                 "sessions":[home,"ambiguous","shared","wrong-folder"]}
            ])
            .to_string(),
        )
        .unwrap();
        let lookup = |name: &str, bot: Option<&str>, hidden: &[&str]| {
            let mut input = scope(root);
            input["sessionRef"] = json!(name);
            input["bot"] = json!(bot);
            input["hidden"] = json!(hidden);
            serde_json::from_value::<Lookup>(input).unwrap()
        };
        assert!(
            by_native_id(lookup(home, None, &[]), true)
                .unwrap()
                .is_none()
        );
        assert!(tab_resume(lookup(home, None, &[])).unwrap().is_none());
        assert!(tail(lookup("outside", None, &[])).is_err());
        assert!(tail(lookup(home, None, &[])).is_err());
        assert!(tail(lookup(home, Some("bob"), &[])).is_err());
        for name in ["stray", "wrong-folder", "shared", "ambiguous"] {
            assert!(tail(lookup(name, Some("ada"), &[])).is_err(), "{name}");
        }
        for hidden in [home, &reference] {
            assert!(tail(lookup(home, Some("ada"), &[hidden])).is_err());
        }
        let (paths, rows) = tail(lookup(home, Some("ada"), &[])).unwrap();
        assert!(paths.contains(&reference) && paths.contains(&home.to_string()));
        assert_eq!(rows.len(), 1);
        assert!(rows[0].to_string().contains("private fixture detail"));
    }

    #[tokio::test]
    async fn a_missing_login_only_allows_a_read_until_the_home_is_deleted() {
        use super::super::deleted;
        let _lock = crate::TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let folder = root.join("bots").join("ada");
        std::fs::create_dir_all(&folder).unwrap();
        let native = "removed-home-test";
        let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
        let id = cli_journal_id(backend, native);
        let mut header = JournalHeader::new(&id, backend);
        header.cwd = Some(folder.clone());
        header.metadata.insert("accountId".into(), "removed".into());
        header
            .metadata
            .insert("catalogNativeId".into(), native.into());
        let store = JournalStore::new(root.join("agent-journals"));
        store.create_new(&header).unwrap();
        message(&store, &id);
        std::fs::write(
            root.join("bots.json"),
            json!([
                {"id":"ada","name":"Ada","folder":folder,"home":native,"sessions":[native]}
            ])
            .to_string(),
        )
        .unwrap();
        let mut input = scope(root);
        input["sessionRef"] = json!(native);
        input["bot"] = json!("ada");
        let input: Lookup = serde_json::from_value(input).unwrap();
        assert!(tail(input.clone()).is_ok());
        let before = deleted::use_file(Some(root.join("deleted-sessions.json")));
        deleted::add_of(native, None, Some(backend));
        let read = tail(input);
        deleted::use_file(before);
        assert!(read.is_err());
    }

    #[test]
    fn a_bots_chat_gives_its_tail_only_to_a_pick_of_that_bot() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
        let folder = root.join("bots").join("ada");
        std::fs::create_dir_all(&folder).unwrap();
        let store = JournalStore::new(root.join("agent-journals"));
        let save = |native: &str| {
            let id = cli_journal_id(backend, native);
            let mut header = JournalHeader::new(&id, backend);
            header.cwd = Some(folder.clone());
            header
                .metadata
                .insert("catalogNativeId".into(), native.into());
            header.metadata.insert("accountId".into(), "acc".into());
            store.create_new(&header).unwrap();
            message(&store, &id);
        };
        save("home");
        save("stray");
        std::fs::write(
            root.join("accounts.json"),
            json!({"version":2,"revision":1,"accounts":[{"id":"acc","kind":"provider_cli","backend":backend,
                "label":"a","enabled":true,"storageSpec":{"kind":"managed_cli_home","relative_dir":"codex/acc",
                "isolated":true,"env_var":"CODEX_HOME"},"status":{"state":"ready"},"createdAtMs":1,"updatedAtMs":1}]})
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            root.join("bots.json"),
            json!([{"id":"b1","name":"ada","folder":folder,"home":"home","sessions":["home"]},
                {"id":"b2","name":"bob","folder":root.join("bots").join("bob"),"home":null,"sessions":[]}])
            .to_string(),
        )
        .unwrap();
        let ask = |session: &str, bot: Option<&str>| {
            let mut query = scope(root);
            query["sessionRef"] = json!(session);
            query["bot"] = json!(bot);
            tail(serde_json::from_value(query).unwrap())
        };
        let (names, rows) = ask("home", Some("b1")).unwrap();
        assert!(names.contains(&"home".to_owned()));
        assert_eq!(rows.len(), 1);
        for (session, bot) in [("home", None), ("home", Some("b2")), ("stray", Some("b1"))] {
            assert!(ask(session, bot).is_err(), "{session} {bot:?}");
        }
    }

    #[test]
    fn the_stored_tail_is_the_end_of_the_history_and_refuses_what_the_history_refuses() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let backend = BackendId::DirectApi(DirectApiProvider::Anthropic);
        let store = journal(root, backend, "first");
        for at in 1..=300 {
            store
                .append_entry(
                    "first",
                    &JournalEntry::Message {
                        seq: at,
                        timestamp_ms: at,
                        message: ConversationMessage::user(format!("prompt {at}")),
                    },
                )
                .unwrap();
        }
        let query = |reference: &str, hidden: &[&str]| -> Lookup {
            let mut query = scope(root);
            query["sessionRef"] = json!(reference);
            query["hidden"] = json!(hidden);
            serde_json::from_value(query).unwrap()
        };
        let reference = "momo-journal:anthropic:first";
        let whole = history(query(reference, &[])).unwrap();
        let (names, end) = tail(query(reference, &[])).unwrap();
        assert_eq!(names, [reference, "direct:first"]);
        assert_eq!(end.len(), super::super::tail::ROWS);
        assert_eq!(end, whole[whole.len() - end.len()..]);
        assert!(tail(query(reference, &[reference])).is_err());
        assert!(tail(query("momo-journal:openai:first", &[])).is_err());
        assert!(tail(query("direct:unknown", &[])).is_err());
    }

    /// Between the check and the read another file can take the journal's name: its rows are nobody's here.
    #[test]
    fn rows_count_only_from_the_journal_whose_header_was_checked() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let checked = BackendId::DirectApi(DirectApiProvider::Anthropic);
        let store = journal(root, checked, "same");
        message(&store, "same");
        let header = store.header("same").unwrap().unwrap();
        assert!(read_of(&store.catalog_tail("same").unwrap(), &header));
        for (backend, cwd) in [
            (
                BackendId::DirectApi(DirectApiProvider::OpenAi),
                header.cwd.clone(),
            ),
            (checked, Some(root.join("elsewhere"))),
        ] {
            std::fs::remove_file(store.path_for("same").unwrap()).unwrap();
            let mut other = header.clone();
            other.backend = backend;
            other.cwd = cwd;
            store.create_new(&other).unwrap();
            message(&store, "same");
            for read in [store.catalog_tail("same"), store.catalog_history("same")] {
                assert!(!read_of(&read.unwrap(), &header));
            }
        }
    }

    #[test]
    fn a_started_owner_promotes_once_and_distinct_backends_keep_distinct_rows() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let b = BackendId::ProviderCli(ProviderCliKind::Codex);
        let c = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
        let mut lane = json!({"ownerRef":"momo-live:once","tabId":"test-tab","cwd":root,"kind":"agent","backend":b,
                              "stamp":0,"status":"running"});
        assert_eq!(
            read(root, json!([]), json!([lane]))["sessions"][0]["path"],
            "momo-live:once"
        );
        lane["sessionPath"] = json!("not-yet-saved");
        assert_eq!(
            read(root, Value::Null, json!([lane]))["sessions"][0]["sessionRef"],
            "momo-live:once"
        );
        assert!(
            read(root, Value::Null, json!([]))["sessions"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        lane["sessionPath"] = Value::Null;
        for backend in [b, c] {
            let id = cli_journal_id(backend, "same");
            message(&journal(root, backend, &id), &id);
        }
        // Disk observation can precede the adapter confirming its native id.
        let _ = read(root, json!([]), json!([lane]));
        lane["sessionPath"] = json!("same");
        let answer = read(root, json!([]), json!([lane]));
        let rows = answer["sessions"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(
            rows.iter()
                .filter(|s| s["sessionRef"] == "momo-live:once")
                .count(),
            1
        );
        let closed = read(root, json!([]), json!([]));
        let closed = closed["sessions"].as_array().unwrap();
        assert_eq!(closed.len(), 2);
        assert!(
            closed
                .iter()
                .any(|s| s["sessionRef"] == "momo-live:once" && s["heldOnHost"].is_null())
        );
    }

    #[test]
    fn tab_resume_requires_one_visible_journal_and_its_enabled_account() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let native = "thread-without-handle";
        let store = JournalStore::new(root.join("agent-journals"));
        let add = |provider| {
            let backend = BackendId::ProviderCli(provider);
            let id = cli_journal_id(backend, native);
            let mut header = JournalHeader::new(&id, backend);
            header.cwd = Some(root.to_owned());
            header
                .metadata
                .insert("catalogNativeId".into(), native.into());
            header
                .metadata
                .insert("accountId".into(), provider.to_string());
            store.create_new(&header).unwrap();
            journal_ref(backend, &id)
        };
        let lookup = |path: &str| {
            let mut query = scope(root);
            query["sessionRef"] = json!(path);
            tab_resume(serde_json::from_value(query).unwrap())
        };
        let accounts = |enabled| {
            let rows = ["codex", "claude_code"].map(|provider| json!({
                "id":provider,"kind":"provider_cli","backend":{"kind":"provider_cli","provider":provider},
                "label":provider,"enabled":enabled,"status":{"state":"ready"},"createdAtMs":1,"updatedAtMs":1,
                "storageSpec":{"kind":"managed_cli_home","isolated":true,"relative_dir":format!("{provider}/fixture"),
                    "env_var":"HOME","secret_ref":provider}
            }));
            std::fs::write(
                root.join("accounts.json"),
                json!({"version":2,"revision":1,"accounts":rows}).to_string(),
            )
            .unwrap();
        };
        let reference = add(ProviderCliKind::Codex);
        accounts(false);
        assert!(lookup(native).unwrap().is_none());
        assert!(lookup(&reference).unwrap().is_none());
        accounts(true);
        let handle = lookup(native).unwrap().unwrap();
        assert_eq!(handle.native_id, native);
        assert_eq!(handle.cwd.as_deref(), Some(root));
        assert_eq!(handle.account_id(), Some("codex"));
        assert_eq!(lookup(&reference).unwrap(), Some(handle.clone()));
        assert!(lookup("missing").unwrap().is_none());
        for bad in [
            "../thread",
            r"C:\thread",
            "a.jsonl",
            "momo-journal:codex:../thread",
        ] {
            assert!(lookup(bad).is_err(), "{bad}");
        }
        add(ProviderCliKind::ClaudeCode);
        assert!(lookup(native).is_err());
        assert_eq!(lookup(&reference).unwrap(), Some(handle));
    }

    #[test]
    fn resume_requires_the_enabled_owner_and_the_backend_specific_journal_id() {
        let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
        let id = cli_journal_id(backend, "sample-thread");
        let mut header = JournalHeader::new(id, backend);
        header
            .metadata
            .insert("catalogNativeId".into(), "sample-thread".into());
        header.metadata.insert("accountId".into(), "fixture".into());
        let owners = HashMap::from([("fixture".into(), backend)]);
        assert!(resume(&header, &HashMap::new()).is_none());
        assert_eq!(resume(&header, &owners).unwrap().native_id, "sample-thread");
        header
            .metadata
            .insert("catalogNativeId".into(), "different-thread".into());
        assert!(resume(&header, &owners).is_none());
    }

    #[test]
    fn an_invalid_journal_does_not_hide_other_histories_and_renaming_preserves_messages() {
        let d = tempfile::tempdir().unwrap();
        let b = BackendId::DirectApi(DirectApiProvider::OpenAi);
        let store = journal(d.path(), b, "valid");
        message(&store, "valid");
        store.set_catalog_title("valid", b, "Saved title").unwrap();
        std::fs::write(store.path_for("broken").unwrap(), b"{}\n").unwrap();
        let catalog = read(d.path(), Value::Null, json!([]));
        assert_eq!(catalog["sources"]["native"], false);
        assert_eq!(catalog["sessions"][0]["title"], "Saved title");
        assert_eq!(store.catalog_history("valid").unwrap().messages.len(), 1);
    }

    #[cfg(windows)]
    #[test]
    fn renaming_a_journal_retries_until_a_windows_reader_releases_it() {
        use std::os::windows::fs::OpenOptionsExt;
        let d = tempfile::tempdir().unwrap();
        let backend = BackendId::DirectApi(DirectApiProvider::OpenAi);
        let store = journal(d.path(), backend, "held");
        message(&store, "held");
        let blocker = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1) // FILE_SHARE_READ, without FILE_SHARE_DELETE.
            .open(store.path_for("held").unwrap())
            .unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(100));
            drop(blocker);
        });
        store.set_catalog_title("held", backend, "Renamed").unwrap();
        release.join().unwrap();
        assert_eq!(
            read(d.path(), Value::Null, json!([]))["sessions"][0]["title"],
            "Renamed"
        );
        assert_eq!(store.catalog_history("held").unwrap().messages.len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn catalog_never_follows_a_journal_or_root_link() {
        use std::os::unix::fs::symlink;
        let d = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let original = journal(
            outside.path(),
            BackendId::DirectApi(DirectApiProvider::OpenAi),
            "outside",
        );
        message(&original, "outside");
        let folder = d.path().join("agent-journals");
        symlink(original.root(), &folder).unwrap();
        let blocked = read(d.path(), json!([]), json!([]));
        assert_eq!(blocked["sources"]["native"], false);
        assert_eq!(blocked["sessions"], json!([]));
        std::fs::remove_file(&folder).unwrap();
        std::fs::create_dir(&folder).unwrap();
        symlink(
            original.path_for("outside").unwrap(),
            folder.join("outside.jsonl"),
        )
        .unwrap();
        assert_eq!(read(d.path(), json!([]), json!([]))["sessions"], json!([]));
        let mut query = scope(d.path());
        query["sessionRef"] = json!("momo-journal:openai:outside");
        assert!(history(serde_json::from_value(query).unwrap()).is_err());
    }

    #[test]
    fn live_lanes_preserve_opened_by_session_for_non_omp_and_unsaved_workers() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        let backend = BackendId::ProviderCli(ProviderCliKind::Antigravity);
        let worker_id = "agy-worker-1";
        let journal_id = cli_journal_id(backend, worker_id);
        let store = journal(root, backend, &journal_id);
        message(&store, &journal_id);
        let lanes = json!([
            {
                "ownerRef": "momo-live:w1",
                "tabId": "tab-w1",
                "cwd": root,
                "kind": "agent",
                "backend": backend,
                "sessionPath": worker_id,
                "journalId": journal_id,
                "openedBySession": "agy-momo-home",
                "title": "Worker 1",
                "stamp": 10,
                "status": "running"
            },
            {
                "ownerRef": "momo-live:w2",
                "tabId": "tab-w2",
                "cwd": root,
                "kind": "agent",
                "backend": backend,
                "sessionPath": Value::Null,
                "journalId": Value::Null,
                "openedBySession": "agy-momo-home",
                "title": "Worker 2 unsaved",
                "stamp": 20,
                "status": "running"
            }
        ]);
        let catalog = read(root, json!([]), lanes);
        let rows = catalog["sessions"].as_array().unwrap();
        let saved_row = rows
            .iter()
            .find(|r| r["ownerTabId"] == "tab-w1")
            .expect("saved non-omp worker row");
        assert_eq!(saved_row["viewPath"], worker_id);
        assert_eq!(saved_row["openedBySession"], "agy-momo-home");
        let unsaved_row = rows
            .iter()
            .find(|r| r["ownerTabId"] == "tab-w2")
            .expect("unsaved worker row");
        assert_eq!(unsaved_row["path"], "momo-live:w2");
        assert_eq!(unsaved_row["openedBySession"], "agy-momo-home");
    }

    #[tokio::test]
    async fn worker_delete_removes_native_journals_and_only_their_history() {
        let _guard = crate::TEST_LOCK.lock().await;
        for backend in [
            BackendId::ProviderCli(ProviderCliKind::Codex),
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            BackendId::ProviderCli(ProviderCliKind::Antigravity),
            BackendId::DirectApi(DirectApiProvider::OpenAi),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let pending = "momo-pending-worker-fixture";
            let native = if matches!(backend, BackendId::DirectApi(_)) {
                "direct:worker-fixture"
            } else {
                "worker-fixture"
            };
            let id = AdapterRegistry::journal_id(backend, native).unwrap();
            let store = JournalStore::new(root.join("agent-journals"));
            let mut header = JournalHeader::new(&id, backend);
            header.cwd = Some(root.to_owned());
            if matches!(backend, BackendId::ProviderCli(_)) {
                header
                    .metadata
                    .insert("catalogNativeId".into(), native.into());
                header
                    .metadata
                    .insert("previousPendingId".into(), pending.into());
            }
            store.create_new(&header).unwrap();
            message(&store, &id);
            let history = crate::agent::prompt_history::Store::open(
                &root.join(crate::agent::prompt_history::FILE),
            )
            .unwrap();
            history
                .record("worker task", None, Some(native), 1.0)
                .unwrap();
            history
                .record("keep", None, Some("another-id"), 2.0)
                .unwrap();
            let mut requested = native;
            if matches!(backend, BackendId::ProviderCli(_)) {
                // The old file is already gone, but the worker snapshot still names it.
                requested = pending;
                history
                    .record("pending task", None, Some(pending), 3.0)
                    .unwrap();
            }
            assert_eq!(
                read(root, json!([]), json!([]))["sessions"]
                    .as_array()
                    .unwrap()
                    .len(),
                1
            );
            let payload = json!({"sessionPath":requested,"backend":backend,
                "resumeHandle":ResumeHandle::new(backend,requested),"onlyIfClosed":true});
            super::super::ipc::tests::worker_delete(root, payload)
                .await
                .unwrap();
            assert!(super::super::deleted::has_of(native, None, Some(backend)));
            assert!(super::super::deleted::has(&journal_ref(backend, &id), None));
            assert!(!store.path_for(&id).unwrap().exists());
            assert_eq!(read(root, json!([]), json!([]))["sessions"], json!([]));
            let recent = history.recent(10, None).unwrap();
            assert_eq!(recent.len(), 1);
            assert_eq!(recent[0].prompt, "keep");
        }
    }

    #[test]
    fn continuation_rows_neither_name_a_journal_nor_replace_a_saved_name() {
        let dir = tempfile::tempdir().unwrap();
        let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
        let id = "continuation-fixture";
        let store = journal(dir.path(), backend, id);
        store
            .append_entry(
                id,
                &JournalEntry::Message {
                    seq: 0,
                    timestamp_ms: 0,
                    message: ConversationMessage::user("[momo-retry-turn]\nResume"),
                },
            )
            .unwrap();
        let title = || read(dir.path(), json!([]), json!([]))["sessions"][0]["title"].clone();
        assert_eq!(title(), Value::Null);
        message(&store, id);
        assert_eq!(title(), "Synthetic headline");
        store.set_catalog_title(id, backend, "User name").unwrap();
        assert!(
            store
                .set_catalog_title(id, backend, "[momo-restart-turn]")
                .is_err()
        );
        assert_eq!(title(), "User name");
    }

    #[test]
    fn deleting_a_bot_chat_preserves_another_bots_pending_journal() {
        let dir = tempfile::tempdir().unwrap();
        // SQLite's NOFOLLOW also rejects the macOS /var symlink.
        let root = &dir.path().canonicalize().unwrap();
        let store = JournalStore::new(root.join("agent-journals"));
        let backend = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
        let pending = "momo-pending-bot-fixture";
        let confirmed = "550e8400-e29b-41d4-a716-446655440257";
        let old_id = cli_journal_id(backend, pending);
        let mut old = JournalHeader::new(&old_id, backend);
        old.cwd = Some(root.join("bots/other"));
        store.create_new(&old).unwrap();
        let id = cli_journal_id(backend, confirmed);
        let mut chat = JournalHeader::new(&id, backend);
        chat.cwd = Some(root.join("bots/helper"));
        chat.metadata
            .insert("catalogNativeId".into(), confirmed.into());
        chat.metadata
            .insert("previousPendingId".into(), pending.into());
        store.create_new(&chat).unwrap();
        let history = crate::agent::prompt_history::Store::open(
            &root.join(crate::agent::prompt_history::FILE),
        )
        .unwrap();
        history.record("keep", None, Some(pending), 1.0).unwrap();

        // A delete requested by the provisional id must not redirect to the other bot either.
        let redirect = promoted_native(root, backend, pending).unwrap();
        let deleted =
            delete_with_aliases(&store, &id, backend, JournalDeleteSource::Store, None).unwrap();
        assert!(!store.path_for(&id).unwrap().exists());
        assert_eq!(store.header(&old_id).unwrap(), Some(old));
        assert!(redirect.is_none());
        assert!(deleted.pending_native_id.is_none());
        assert!(deleted.pending_journal_ref.is_none());
        assert_eq!(history.recent(10, None).unwrap()[0].prompt, "keep");
    }

    #[test]
    fn deleting_promoted_native_journal_removes_previous_pending_journal_and_hides_both() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        let backend = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
        let pending_id = "momo-pending-worker-256";
        let confirmed_id = "550e8400-e29b-41d4-a716-446655440256";
        let pending_jid = cli_journal_id(backend, pending_id);
        let confirmed_jid = cli_journal_id(backend, confirmed_id);

        let store = JournalStore::new(root.join("agent-journals"));
        let mut pending_header = JournalHeader::new(&pending_jid, backend);
        pending_header.cwd = Some(root.to_owned());
        store.create_new(&pending_header).unwrap();
        message(&store, &pending_jid);

        let mut confirmed_header = JournalHeader::new(&confirmed_jid, backend);
        confirmed_header.cwd = Some(root.to_owned());
        confirmed_header
            .metadata
            .insert("catalogNativeId".into(), confirmed_id.into());
        confirmed_header
            .metadata
            .insert("previousPendingId".into(), pending_id.into());
        store.create_new(&confirmed_header).unwrap();
        message(&store, &confirmed_jid);

        // Before deletion, the confirmed journal appears (hiding the promoted pending one).
        let before = read(root, json!([]), json!([]));
        assert_eq!(before["sessions"].as_array().unwrap().len(), 1);
        assert_eq!(
            before["sessions"][0]["path"],
            journal_ref(backend, &confirmed_jid)
        );

        // Deleting the confirmed journal also removes the leftover pending journal so it never reappears.
        delete_journal_id_with_aliases(&store, &confirmed_header.journal_id, backend).unwrap();
        assert!(!store.path_for(&confirmed_jid).unwrap().exists());
        assert!(!store.path_for(&pending_jid).unwrap().exists());
        let after = read(root, json!([]), json!([]));
        assert_eq!(after["sessions"], json!([]));
    }
}
