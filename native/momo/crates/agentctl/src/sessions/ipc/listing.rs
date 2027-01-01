//! Page reads of the stock index, the owner catalog and the numbered copies
//! shared by a computer's windows. A cold index uses the installed stock
//! worker, including its first-prompt parser, then the same native enrichment,
//! chat labels, duplicate suppression and search allowlist as a watched index.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Weak};

use super::*;
use crate::agentctl::service::host::canonical_local_path_key;
use crate::remote::devices::{client, host_call};
use crate::schedules::rules::{Local, date_parse, iso};
use crate::sessions::{blocking, catalog, deleted, enrich};

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Hosted {
    #[serde(skip)]
    events: Option<Events>,
    opening: Vec<String>,
    exiting: Vec<String>,
    lanes: Vec<Value>,
    problems: HashMap<String, String>,
    openers: Vec<(String, String)>,
}

static HOSTED: LazyLock<Mutex<Hosted>> = LazyLock::new(Default::default);
static HOST_EXIT: tokio::sync::Notify = tokio::sync::Notify::const_new();

pub(super) fn register(registry: &mut Registry) {
    registry.add_push("sessions.hosted", |push| {
        if let Ok(mut facts) = serde_json::from_str::<Hosted>(push.params.get()) {
            facts.events = Some(push.events);
            let previous = std::mem::replace(&mut *HOSTED.relock(), facts);
            if !previous.exiting.is_empty() {
                HOST_EXIT.notify_waiters();
            }
        }
    });
}

fn hosted() -> std::sync::MutexGuard<'static, Hosted> {
    let mut facts = HOSTED.relock();
    if facts
        .events
        .as_ref()
        .is_some_and(|events| !events.same_output(events))
    {
        *facts = Hosted::default();
    }
    facts
}

pub fn hosted_lanes() -> Vec<Value> {
    hosted().lanes.clone()
}

fn includes_session(paths: &[String], path: &str) -> bool {
    if paths.is_empty() {
        return false;
    }
    let key = path
        .ends_with(".jsonl")
        .then(|| canonical_local_path_key(path));
    paths.iter().any(|file| {
        file == path
            || key.as_ref().is_some_and(|key| {
                file.ends_with(".jsonl") && &canonical_local_path_key(file) == key
            })
    })
}

pub fn hosted_opening(path: &str) -> bool {
    includes_session(&hosted().opening, path)
}

/// A host can drop its last view while omp still owns the file. Subscribe
/// before checking the snapshot so even an immediate exit wakes this waiter.
pub(super) async fn wait_hosted_exit(path: &str) -> Result<(), Fault> {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let changed = HOST_EXIT.notified();
            if !includes_session(&hosted().exiting, path) {
                break;
            }
            changed.await;
        }
    })
    .await
    .map_err(|_| {
        Fault::new(
            "session_running",
            "A paired device is still closing this session",
        )
    })
}

fn session_path(row: &Value) -> &str {
    row["path"].as_str().unwrap_or_default()
}

pub(super) fn sort(rows: &mut [Value]) {
    rows.sort_by_cached_key(|row| {
        let at = row["modified"]
            .as_str()
            .and_then(|s| date_parse(s, &Local))
            .unwrap_or(0);
        (
            std::cmp::Reverse(at),
            session_path(row).encode_utf16().collect::<Vec<_>>(),
        )
    });
}

fn reply(value: Reply) -> Result<Value, Fault> {
    serde_json::from_str(value.result.get()).map_err(Fault::internal)
}

/// Stock's dates are ISO strings. Keep the canonical cwd and the same allowlist of
/// fields as the stock client. Never expose a storage field added by a newer omp.
fn project_stock(rows: &mut [Value], patches: Value) {
    let mut resolved = HashMap::<String, String>::new();
    for row in &mut *rows {
        if let Some(fields) = row.as_object_mut() {
            fields.retain(|key, _| {
                matches!(
                    key.as_str(),
                    "path"
                        | "id"
                        | "title"
                        | "cwd"
                        | "created"
                        | "modified"
                        | "messageCount"
                        | "size"
                        | "status"
                        | "firstMessage"
                        | "parentSessionPath"
                        | "promptOriginDevice"
                )
            });
            fields.entry("title").or_insert(Value::Null);
            fields.entry("status").or_insert(json!("unknown"));
        }
        if !cfg!(windows)
            && let Some(folder) = row["cwd"].as_str().filter(|p| absolute(p))
        {
            let real = resolved.entry(folder.to_string()).or_insert_with(|| {
                std::fs::canonicalize(folder)
                    .ok()
                    .and_then(|p| p.into_os_string().into_string().ok())
                    .unwrap_or_else(|| folder.to_owned())
            });
            row["cwd"] = json!(real);
        }
    }
    for patch in patches.as_array().into_iter().flatten() {
        if let Some(row) = patch["row"]
            .as_u64()
            .and_then(|at| rows.get_mut(at as usize))
        {
            if let Some(at) = patch["at"].as_i64() {
                row["modified"] = json!(iso(at));
            }
            for key in ["autoTitle", "botChatId"] {
                if let Some(value) = patch.get(key) {
                    row[key] = value.clone();
                }
            }
        }
    }
    sort(rows);
}

fn labelled(index: &Binding, mut rows: Vec<Value>) -> Result<Vec<Value>, Fault> {
    deleted::retain_visible(&mut rows, |row| row["path"].as_str());
    let params = json!({
        "index":index.index,"root":index.sessions_root,"bots":index.bots,"kinds":index.kinds,"rows":rows
    });
    let answer = reply(crate::sessions::listed(
        serde_json::from_value(params).map_err(Fault::internal)?,
    )?)?;
    let mut kept = Vec::new();
    for entry in answer["listed"].as_array().into_iter().flatten() {
        let Some(row) = entry["row"]
            .as_u64()
            .and_then(|at| rows.get_mut(at as usize))
        else {
            continue;
        };
        if entry["chat"] == true {
            row["kind"] = json!("chat");
        }
        if let Some(bot) = entry.get("botChatId") {
            row["botChatId"] = bot.clone();
        } else if index.bots.is_some()
            && let Some(fields) = row.as_object_mut()
        {
            fields.remove("botChatId");
        }
        kept.push(row.take());
    }
    Ok(kept)
}

/// A child closes or rejoins its parent without writing to its journal.
/// Always project these facts on the owner edition, outside the stock cache.
pub(super) fn families(control_port: Option<u64>, rows: &mut [Value]) {
    if let Some(port) = control_port
        && let Ok(control) = crate::agentctl::service::instance(port)
    {
        let restored = control
            .restored_sidebar_families()
            .into_iter()
            .collect::<HashMap<_, _>>();
        let fates = control.fates();
        let calls = control.calls();
        let closed = fates
            .person_closed_children(calls.as_deref())
            .into_iter()
            .map(|(path, opener, at)| (path, (opener, at)))
            .collect::<HashMap<_, _>>();
        for row in rows {
            if row["kind"] == "chat" {
                continue;
            }
            let remote = row["promptOriginDevice"].is_string();
            if let Some(parent) = restored.get(session_path(row)) {
                row["restoredFamily"] = if remote { Value::Null } else { json!(parent) };
                continue;
            }
            if remote {
                continue;
            }
            if let Some((opener, at)) = closed.get(session_path(row))
                && row["modified"]
                    .as_str()
                    .and_then(|s| date_parse(s, &Local))
                    .is_some_and(|time| time as f64 <= *at)
            {
                row["openedBySession"] = json!(opener);
                row["personClosedChild"] = json!(true);
            }
        }
    }
}

async fn scan_stock(index: Binding) -> Result<Vec<Value>, Fault> {
    let Some((host, events)) = crate::stock::desktop() else {
        return Err(Fault::new(
            "sessions_unavailable",
            "Stock session storage is not connected",
        ));
    };
    let root = index
        .sessions_root
        .as_ref()
        .ok_or_else(|| Fault::new("sessions_unavailable", "No session index folder"))?;
    let answer = crate::stock::request_in_process(
        &events,
        host,
        "sessions.list",
        &json!({"sessionsRoot":root}),
        Duration::from_secs(30),
    )
    .await?;
    let Value::Array(mut rows) = answer else {
        return Err(Fault::new("stock_answer", "Expected a session list"));
    };
    let input = json!({"index":index.index,"host":host,"root":root,"full":true,"rows":rows});
    let patches = reply(
        enrich::patches(
            &events,
            serde_json::from_value(input).map_err(Fault::internal)?,
        )
        .await?,
    )?;
    blocking(move || {
        project_stock(&mut rows, patches);
        labelled(&index, rows)
    })
    .await
}

/// One host may split a list over several replies. A version change must start
/// again at zero. A page of a different version can never finish a prior list.
#[derive(Default)]
struct Pages {
    rows: Vec<Value>,
    version: Option<String>,
    resets: usize,
}

fn invalid_page() -> Fault {
    Fault::new("port_error", "Invalid session catalog page")
}

impl Pages {
    fn request(&self) -> Value {
        let mut page = json!({"offset":self.rows.len()});
        if let Some(version) = &self.version {
            page["version"] = json!(version);
        }
        json!({"scope":"global","versioned":true,"page":page})
    }

    fn add(&mut self, device: &str, mut page: Value) -> Result<Option<Value>, Fault> {
        let legacy = page.is_array() && self.version.is_none();
        let mut rows = if legacy {
            page.take()
        } else {
            if !page.is_object() {
                return Err(invalid_page());
            }
            let version = page["version"].as_str().ok_or_else(invalid_page)?;
            if self.version.as_deref().is_some_and(|v| v != version) {
                self.resets += 1;
                if page["offset"] != 0 || self.resets > 2 {
                    return Err(Fault::new(
                        "port_error",
                        "Session catalog changed while reading",
                    ));
                }
                self.rows.clear();
            }
            if page.get("offset").map_or(Some(0), Value::as_u64) != Some(self.rows.len() as u64) {
                return Err(Fault::new("port_error", "Invalid session catalog offset"));
            }
            self.version = Some(version.to_owned());
            page["sessions"].take()
        };
        let batch = rows.as_array_mut().ok_or_else(invalid_page)?;
        if !batch
            .iter()
            .all(|row| row["path"].is_string() && row["modified"].is_string())
        {
            return Err(invalid_page());
        }
        if let Some(next) = page.get("next") {
            if batch.is_empty() || next.as_u64() != Some((self.rows.len() + batch.len()) as u64) {
                return Err(invalid_page());
            }
            self.rows.append(batch);
            return Ok(None);
        }
        self.rows.append(batch);
        let mut sessions = std::mem::take(&mut self.rows);
        sessions.retain(|row| row["ownerDeviceId"].is_null() || row["ownerDeviceId"] == device);
        for row in &mut sessions {
            row["device"] = json!(device);
        }
        sort(&mut sessions);
        // Keep the field order used by the cold catalog's content-derived version.
        let mut catalog = json!({"sessions":[],"hostVersion":self.version});
        catalog["sessions"] = Value::Array(sessions);
        if let Some(sources) = page.get("sources") {
            if !["stock", "live", "native"]
                .iter()
                .all(|key| sources[*key].is_boolean())
            {
                return Err(invalid_page());
            }
            catalog["sources"] = sources.clone();
        }
        Ok(Some(catalog))
    }
}

async fn peer_list(device: &str) -> Result<Value, Fault> {
    let mut pages = Pages::default();
    loop {
        let page = host_call::request(device, "sessions.list", pages.request(), None).await?;
        if let Some(whole) = pages.add(device, page)? {
            return Ok(whole);
        }
    }
}

/// The hub and outstanding readers share one immutable edition. A new publication replaces
/// the Arc, so neither a reconnect nor a reused offset can pick up the previous row sizes.
#[derive(Debug, Default)]
pub struct Edition {
    pub version: String,
    pub sessions: Vec<Value>,
    pub sources: Option<Value>,
    lengths: OnceLock<Vec<OnceLock<serde_json::Result<usize>>>>,
}

impl Edition {
    pub fn new(version: String, sessions: Vec<Value>, sources: Option<Value>) -> Self {
        Self {
            version,
            sessions,
            sources,
            lengths: OnceLock::new(),
        }
    }

    /// Measure only rows reached by a paired read, including a page's one-row lookahead.
    /// The scratch buffer stays with the request. The edition keeps only the lengths.
    pub(super) fn row_bytes(&self, i: usize, scratch: &mut Vec<u8>) -> Result<usize, Fault> {
        let lengths = self
            .lengths
            .get_or_init(|| (0..self.sessions.len()).map(|_| OnceLock::new()).collect());
        lengths[i]
            .get_or_init(|| {
                scratch.clear();
                serde_json::to_writer(&mut *scratch, &self.sessions[i]).map(|()| scratch.len())
            })
            .as_ref()
            .copied()
            .map_err(Fault::internal)
    }

    pub(super) fn metadata(&self) -> Value {
        let mut result = json!({"version":self.version,"sessions":[]});
        if let Some(sources) = &self.sources {
            result["sources"] = sources.clone();
        }
        result
    }

    /// Only a caller returning or modifying the whole catalog needs an owned row array.
    pub fn into_value(self: Arc<Self>) -> Value {
        let mut result = self.metadata();
        result["sessions"] = Value::Array(match Arc::try_unwrap(self) {
            Ok(edition) => edition.sessions,
            Err(edition) => edition.sessions.clone(),
        });
        result
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Revision {
    pub id: u64,
    pub generation: i64,
}

pub struct Publication {
    pub at: Revision,
    pub fresh: bool,
    pub copy: Option<Arc<Edition>>,
}

/// A failed host read must also end its reading mark on the same instance.
pub struct Completion {
    pub at: Revision,
    pub catalog: Option<Value>,
}

type CatalogAccess = fn(&str, Option<Completion>) -> Result<Option<Publication>, Fault>;
type Summaries = fn(Option<Value>) -> Value;
static PUBLICATIONS: OnceLock<(CatalogAccess, Summaries)> = OnceLock::new();

pub fn install_publications(access: CatalogAccess, summaries: Summaries) {
    let _ = PUBLICATIONS.set((access, summaries));
}

/// The instance is chosen by its desktop binding, never an id supplied by an IPC caller.
async fn on_hub<T: Default + Send + 'static>(
    run: impl FnOnce(CatalogAccess, Summaries) -> Result<T, Fault> + Send + 'static,
) -> Result<T, Fault> {
    let Some(&(access, summaries)) = PUBLICATIONS.get() else {
        return Ok(T::default());
    };
    let (send, recv) = tokio::sync::oneshot::channel();
    crate::hub::post(move || {
        let _ = send.send(run(access, summaries));
    });
    recv.await
        .map_err(|_| Fault::new("sessions_unavailable", "The session index has closed"))?
}

async fn publication(key: &str, write: Option<Completion>) -> Result<Option<Publication>, Fault> {
    let key = key.to_owned();
    on_hub(move |access, _| access(&key, write)).await
}

/// Before a desktop feed opens, two simultaneous page reads still share one
/// scan. Only readers already waiting on it keep the result. A standalone
/// desktop has no file watcher until its profile finishes opening.
type Scan = tokio::sync::OnceCell<Arc<Edition>>;
type Scans = HashMap<(String, Option<Revision>), Weak<Scan>>;
static SCANS: LazyLock<Mutex<Scans>> = LazyLock::new(Default::default);

fn scan(key: &str, at: Option<Revision>) -> Arc<Scan> {
    let mut scans = SCANS.relock();
    let place = (key.to_owned(), at);
    if let Some(cell) = scans.get(&place).and_then(Weak::upgrade) {
        return cell;
    }
    scans.retain(|_, cell| cell.strong_count() > 0);
    let cell = Arc::new(Scan::new());
    scans.insert(place, Arc::downgrade(&cell));
    cell
}

/// Every ask of one generation shares one read. An ask that waited for a read that failed reads in its place.
async fn read(
    key: &str,
    run: impl Future<Output = Result<Value, Fault>>,
) -> Result<Arc<Edition>, Fault> {
    let mut run = std::pin::pin!(run);
    loop {
        let at = if let Some(before) = publication(key, None).await? {
            if before.fresh {
                return before.copy.ok_or_else(invalid_page);
            }
            Some(before.at)
        } else {
            None
        };
        let cell = scan(key, at);
        let shared = cell
            .get_or_try_init(|| async {
                if key.starts_with("peer:") {
                    // The failed read ended the mark that keeps a change from refusing this one's answer, and the
                    // generation may have moved on. Asking again marks it; a newer generation has its own shared read.
                    let now = publication(key, None).await?;
                    if now.as_ref().is_some_and(|p| p.fresh) || now.map(|p| p.at) != at {
                        return Err(None);
                    }
                }
                let mut data = match run.as_mut().await {
                    Ok(data) => data,
                    Err(error) => {
                        // The host's next change must not wait for an answer that never comes.
                        if key.starts_with("peer:")
                            && let Some(at) = at
                        {
                            let _ = publication(key, Some(Completion { at, catalog: None })).await;
                        }
                        return Err(Some(error));
                    }
                };
                if let Some(at) = at {
                    let written = publication(
                        key,
                        Some(Completion {
                            at,
                            catalog: Some(data),
                        }),
                    )
                    .await?;
                    return written
                        .and_then(|p| p.copy)
                        .ok_or_else(|| Some(invalid_page()));
                }
                if let Some(fields) = data.as_object_mut() {
                    fields.remove("hostVersion");
                }
                // An unattended desktop can read before any mirror has attached.
                // Never use another feed's epoch for these rows.
                let digest =
                    crate::sha256_hex(&serde_json::to_vec(&data).map_err(Fault::internal)?);
                let Value::Array(sessions) = data["sessions"].take() else {
                    return Err(Some(invalid_page()));
                };
                Ok(Arc::new(Edition::new(
                    format!("{}.1", &digest[..16]),
                    sessions,
                    data.as_object_mut().and_then(|v| v.remove("sources")),
                )))
            })
            .await;
        match shared {
            Ok(copy) => return Ok(Arc::clone(copy)),
            Err(Some(error)) => return Err(error),
            Err(None) => {}
        }
    }
}

/// [`read`] with a scripted host, for `momo-core`'s tests: the list state it asks is that crate's.
#[cfg(feature = "test-support")]
pub async fn read_shared(
    key: &str,
    run: impl Future<Output = Result<Value, Fault>>,
) -> Result<Value, Fault> {
    read(key, run).await.map(Edition::into_value)
}

pub(super) async fn stock_rows(ctx: &IpcContext, index: &Binding) -> Result<Value, Fault> {
    let name = index
        .index
        .as_ref()
        .ok_or_else(|| Fault::new("sessions_unavailable", "No session index"))?;
    read(&format!("index:{name}"), async {
        let mut rows = if index.bots.is_some()
            && !crate::accounts::has_enabled_account_for(crate::agent::BackendId::Omp)
        {
            Vec::new()
        } else {
            scan_stock(index.clone()).await?
        };
        if cfg!(windows)
            && let Some(profile) = ctx.user_data.clone()
        {
            let wsl = blocking(move || {
                crate::wsl_copy::catalog::rows(&profile).map_err(crate::sessions::wsl_fault)
            })
            .await?;
            if !wsl.is_empty() {
                rows.extend(wsl.into_iter().map(|row| json!(row)));
                sort(&mut rows);
            }
        }
        deleted::retain_visible(&mut rows, |row| row["path"].as_str());
        let mut catalog = json!({});
        catalog["sessions"] = Value::Array(rows);
        Ok(catalog)
    })
    .await
    .map(Edition::into_value)
}

/// Scratch ownership is updated synchronously on the hub before a tab can
/// spawn. Consult that ledger, including its pending saves, for all candidate
/// folders in one job. The sidebar already holds its service lock here.
async fn scratch(
    index: &Binding,
    profile: &std::path::Path,
    mut folders: HashSet<String>,
) -> Result<Value, Fault> {
    let Some(root) = index.scratch_root.clone() else {
        return Ok(json!({}));
    };
    let file = profile.join("session-scratch.json");
    let cwd = index.process_cwd.clone().unwrap_or_default();
    if let Ok(Some(saved)) = crate::prefs::get(
        &profile.join("prefs.json").to_string_lossy(),
        "sidebarProjects",
    ) {
        folders.extend(
            saved["projects"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|p| p["path"].as_str().map(str::to_owned)),
        );
        if let Some(trees) = saved["worktrees"].as_object() {
            folders.extend(trees.keys().cloned());
        }
    }
    let (send, recv) = tokio::sync::oneshot::channel();
    crate::hub::post(move || {
        let mut owners = Map::new();
        for folder in folders {
            let Ok(params) = serde_json::value::to_raw_value(
                &json!({"op":"sessionsOf","file":file,"root":root,"folder":folder,"cwd":cwd}),
            ) else {
                continue;
            };
            if let crate::hub::Outcome::Now(Ok(mut answer)) =
                (crate::disk::SCRATCH_OWNERS.call)(0, "ownership", &params)
                && answer["result"].is_array()
            {
                owners.insert(folder, answer["result"].take());
            }
        }
        let _ = send.send(Value::Object(owners));
    });
    recv.await
        .map_err(|_| Fault::new("sessions_unavailable", "The session index has closed"))
}

/// FX22 for a worker checkout. Never request a stock scan: the selected backend may
/// work while OMP cannot start. Do not publish these partial rows to any other reader.
pub async fn worker_folders() -> Result<Vec<String>, Fault> {
    let index = binding();
    let name = index
        .index
        .as_deref()
        .ok_or_else(|| Fault::new("sessions_unavailable", "No session index"))?;
    let stock = publication(&format!("index:{name}"), None).await?;
    let owner = publication("owner", None).await?;
    blocking(move || worker_folders_from(index, stock, owner)).await
}

fn worker_folders_from(
    index: Binding,
    stock: Option<Publication>,
    owner: Option<Publication>,
) -> Result<Vec<String>, Fault> {
    use crate::agent::{AgentError, BackendId, journal::JournalStore};
    use crate::sessions::{catalog_watch, stored};

    let fresh = |page: Option<Publication>| page.filter(|p| p.fresh).and_then(|p| p.copy);
    // With OMP disabled stock_rows can publish an empty list without reading disk.
    let stock = fresh(stock).filter(|_| {
        index.bots.is_none() || crate::accounts::has_enabled_account_for(BackendId::Omp)
    });
    let owner = fresh(owner);
    let mut folders: HashSet<_> = stock
        .iter()
        .chain(owner.iter())
        .flat_map(|copy| &copy.sessions)
        .filter_map(|row| {
            row["cwd"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
        .collect();
    if stock.is_none() {
        let root = index
            .sessions_root
            .ok_or_else(|| Fault::new("sessions_unavailable", "No session index folder"))?;
        stored::worktree_folders(&root, &mut folders).map_err(Fault::io)?;
    }
    if owner
        .as_ref()
        .and_then(|copy| copy.sources.as_ref())
        .is_none_or(|sources| sources["native"] != true)
    {
        let profile = index
            .profile
            .ok_or_else(|| Fault::new("sessions_unavailable", "No session profile"))?;
        let store = JournalStore::new(profile.join("agent-journals"));
        for (_, read) in catalog_watch::catalog_headers(&store).map_err(Fault::io)? {
            match read {
                Ok(Some((header, _))) => {
                    if let Some(cwd) = header.cwd {
                        folders.insert(cwd.to_string_lossy().into_owned());
                    }
                }
                Err(error @ AgentError::Transport { .. }) => return Err(Fault::io(error)),
                // A malformed journal isn't a session. A disappearing one has no folder left to claim.
                Ok(None) | Err(_) => {}
            }
        }
    }
    Ok(folders.into_iter().collect())
}

pub(super) async fn list_known(ctx: IpcContext, folders: bool) -> Result<Value, Fault> {
    let index = binding();
    let stock = stock_rows(&ctx, &index).await;
    if folders {
        let mut stock = stock?;
        let rows = stock["sessions"].as_array_mut().ok_or_else(invalid_page)?;
        deleted::retain_visible(rows, |row| row["path"].as_str());
        return Ok(Value::Array(
            rows.iter()
                .map(|row| json!({"sessionPath":row["path"],"cwd":row["cwd"]}))
                .collect(),
        ));
    }
    // A shell-owned desktop has no host-service publication. Use the same
    // scan for its native journal folders and its stock folder projection.
    let owner = publication("owner", None).await?;
    let cold;
    let catalog = if owner.is_none() && index.bots.is_some() && ctx.user_data.is_some() {
        cold = owner_catalog_from(ctx.clone(), &index, stock.clone()).await?;
        cold["sessions"].as_array().map(Vec::as_slice)
    } else {
        owner
            .as_ref()
            .and_then(|p| p.copy.as_ref())
            .map(|copy| copy.sessions.as_slice())
    };
    // Null means the index was unavailable. In particular layout updates must
    // fail closed, and a refresh must retain previously discovered worktrees.
    let mut sessions = stock
        .map(|mut stock| stock["sessions"].take())
        .unwrap_or_default();
    if let Some(rows) = sessions.as_array_mut() {
        deleted::retain_visible(rows, |row| row["path"].as_str());
    }
    let mut owners = Vec::new();
    let mut known = HashSet::new();
    for row in catalog.unwrap_or_default() {
        if (row["catalogHistory"] == true || row["ownerStatus"].is_string())
            && row["kind"] != "chat"
            && !row["botChatId"].is_string()
            && let Some(cwd) = row["cwd"].as_str().filter(|s| !s.is_empty())
            && known.insert(cwd.to_owned())
        {
            owners.push(cwd);
        }
    }
    known.extend(
        sessions
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|row| row["cwd"].as_str().map(str::to_owned)),
    );
    let scratch = match &ctx.user_data {
        Some(profile) => scratch(&index, profile, known).await?,
        None => json!({}),
    };
    let mut result = json!({"sessions":[],"owners":owners});
    result["sessions"] = sessions;
    result["scratch"] = scratch;
    Ok(result)
}

pub(super) async fn pool_facts(ctx: IpcContext) -> Result<Value, Fault> {
    pool_action(ctx, json!({"action":"listingFacts"})).await
}

/// A tab id may be reused after release. The label belongs to the concrete
/// pool entry and outlives promotion from a pending id to a saved file.
#[derive(Clone, Debug, Default)]
pub struct Identity {
    owner_ref: String,
    stamp: u64,
    file: Option<String>,
    /// Only an explicit, committed model handoff links two backend journals.
    pub continued_from: Vec<String>,
}

impl Identity {
    pub fn continue_from(&mut self, backend: crate::agent::BackendId, previous: &str) {
        let previous = crate::agent::AdapterRegistry::journal_id(backend, previous)
            .map(|id| catalog::journal_ref(backend, &id))
            .unwrap_or_else(|| previous.to_owned());
        if !self.continued_from.contains(&previous) {
            self.continued_from.push(previous);
        }
        // The replacement may have no saved id until its first turn.
        self.file = None;
    }
}

pub fn label_lane(label: &mut Identity, file: Option<&str>) -> (String, u64) {
    if label.owner_ref.is_empty()
        || label
            .file
            .as_deref()
            .is_some_and(|old| Some(old) != file && !old.starts_with("momo-pending-"))
    {
        if !label.owner_ref.is_empty() {
            label.continued_from.clear();
        }
        label.owner_ref = format!("momo-live:{}", momo_remote::web::uploads::uuid());
        label.stamp = crate::clock::now_ms();
    }
    if label.file.as_deref() != file {
        label.file = file.map(str::to_owned);
    }
    (label.owner_ref.clone(), label.stamp)
}

fn attach_lanes(facts: &mut Value) -> Vec<Value> {
    let mut lanes = match facts["lanes"].take() {
        Value::Array(rows) => rows,
        _ => vec![],
    };
    lanes.extend(
        hosted()
            .lanes
            .iter()
            .filter(|row| row["catalog"] == true)
            .cloned(),
    );
    lanes
}

fn held_paths<'a>(facts: &'a Value, hosted: &'a Hosted) -> HashSet<&'a str> {
    let mut held: HashSet<&str> = facts["held"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    held.extend(
        hosted
            .lanes
            .iter()
            .filter_map(|r| r["sessionPath"].as_str()),
    );
    held
}

pub(super) fn agent_held_paths(facts: &Value) -> Value {
    json!(held_paths(facts, &hosted()))
}

pub(super) fn decorate(rows: &mut [Value], facts: &Value) {
    let hosted = hosted();
    let held = held_paths(facts, &hosted);
    let mut openers: HashMap<&str, &str> = hosted
        .openers
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    openers.extend(
        facts["openers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|pair| Some((pair[0].as_str()?, pair[1].as_str()?))),
    );
    for row in rows {
        let path = session_path(row);
        let view = row["viewPath"].as_str();
        let live = held.contains(path) || view.is_some_and(|p| held.contains(p));
        let opener = openers
            .get(path)
            .or_else(|| view.and_then(|p| openers.get(p)))
            .copied();
        let problem = hosted
            .problems
            .get(path)
            .or_else(|| view.and_then(|p| hosted.problems.get(p)));
        if let Some(problem) = problem {
            row["childProblem"] = json!(problem);
        }
        if let Some(opener) = opener {
            row["openedBySession"] = json!(opener);
        } else if (live && row["liveRef"].is_null()) || row.get("openedBySession").is_none() {
            row["openedBySession"] = Value::Null;
        }
        if live || row["heldOnHost"] == true {
            row["heldOnHost"] = json!(true);
            if let Some(fields) = row.as_object_mut() {
                fields.remove("personClosedChild");
            }
        }
    }
}

/// Use the owner's latest close for both local and paired rows, including
/// native journals. A later edit or manual close invalidates the old result.
fn worker_closes(rows: &mut [Value], closes: &HashMap<&str, Option<f64>>) {
    for row in rows {
        if let Some(at) = closes.get(session_path(row)) {
            let finished = at.is_some_and(|at| {
                at > 0.0
                    && row["modified"]
                        .as_str()
                        .and_then(|s| date_parse(s, &Local))
                        .is_some_and(|time| time as f64 <= at)
            });
            row["autoClosedChild"] = json!(finished);
        }
    }
}

async fn owner_catalog(ctx: IpcContext) -> Result<Value, Fault> {
    let index = binding();
    let stock = stock_rows(&ctx, &index).await;
    owner_catalog_from(ctx, &index, stock).await
}

async fn owner_catalog_from(
    ctx: IpcContext,
    index: &Binding,
    stock: Result<Value, Fault>,
) -> Result<Value, Fault> {
    let (Some(profile), Some(bots)) = (&ctx.user_data, &index.bots) else {
        return stock;
    };
    let mut facts = pool_facts(ctx.clone()).await?;
    let lanes = attach_lanes(&mut facts);
    let device = index.device.as_deref().unwrap_or("local");
    let mut stock = match stock {
        Ok(mut rows) => (true, rows["sessions"].take()),
        Err(_) => (
            false,
            publication(
                &format!("index:{}", index.index.as_deref().unwrap_or_default()),
                None,
            )
            .await?
            .and_then(|p| p.copy)
            .map(|copy| Value::Array(copy.sessions.clone()))
            .unwrap_or_default(),
        ),
    };
    if !stock.0 && cfg!(windows) {
        let profile = profile.clone();
        if let Ok(wsl) = blocking(move || {
            crate::wsl_copy::catalog::rows(&profile).map_err(crate::sessions::wsl_fault)
        })
        .await
        {
            let mut rows = match stock.1 {
                Value::Array(rows) => rows,
                _ => Vec::new(),
            };
            rows.retain(|row| !session_path(row).starts_with("momo-wsl:"));
            rows.extend(wsl.into_iter().map(|row| json!(row)));
            stock.1 = Value::Array(rows);
        }
    }
    let mut params =
        json!({"profile":profile,"bots":bots,"device":device,"stockReady":stock.0,"lanes":lanes});
    params["stock"] = stock.1;
    let control_port = index.control_port;
    blocking(move || {
        if let Some(rows) = params["stock"].as_array_mut() {
            families(control_port, rows);
        }
        let mut result = reply(catalog::list(
            serde_json::from_value(params).map_err(Fault::internal)?,
        )?)?;
        if let Some(rows) = result["sessions"].as_array_mut() {
            deleted::retain_visible(rows, |row| row["path"].as_str());
            sort(rows);
            decorate(rows, &facts);
            if let Some(port) = control_port
                && let Ok(control) = crate::agentctl::service::instance(port)
            {
                worker_closes(rows, &control.fates().worker_closes());
            }
        }
        Ok(result)
    })
    .await
}

/// Refresh the owner's publication and emit its delta without making a full IPC answer.
pub async fn refresh_owner(ctx: IpcContext) -> Result<(), Fault> {
    list(ctx, None).await.map(drop)
}

pub(super) async fn list(ctx: IpcContext, device: Option<&str>) -> Result<Arc<Edition>, Fault> {
    match device {
        Some(device) => read(&format!("peer:{device}"), peer_list(device)).await,
        None => read("owner", owner_catalog(ctx)).await,
    }
}

fn ended() -> Fault {
    Fault::new("session_not_open", "This session has ended.")
}

pub async fn catalog_row(ctx: IpcContext, path: &str) -> Result<Value, Fault> {
    let mut list = owner_catalog(ctx).await?;
    let row = list["sessions"]
        .as_array_mut()
        .and_then(|rows| {
            rows.iter_mut()
                .find(|row| row["sessionRef"] == path || row["path"] == path)
        })
        .ok_or_else(ended)?
        .take();
    if session_path(&row).starts_with("momo-live:") && !row["liveRef"].is_string() {
        return Err(ended());
    }
    Ok(row)
}

/// `catalog_row` for a tab that is about to open `path`, which reads the row's path and live holder only: nearly every
/// open, also of a conversation a lane runs or a model switch continued, is settled without listing the owner's others.
pub async fn opening_row(ctx: IpcContext, path: &str) -> Result<Value, Fault> {
    let index = binding();
    if let (Some(profile), Some(bots)) = (&ctx.user_data, &index.bots) {
        let lanes = attach_lanes(&mut pool_facts(ctx.clone()).await?);
        let device = index.device.as_deref().unwrap_or("local");
        let input = serde_json::from_value(
            json!({"profile":profile,"bots":bots,"device":device,"lanes":lanes,"sessionRef":path}),
        )
        .map_err(Fault::internal)?;
        if let Some(opened) = blocking(move || catalog::opened(input)).await? {
            return Ok(json!(opened));
        }
    }
    catalog_row(ctx, path).await
}

pub(super) async fn catalog_lane(ctx: IpcContext, path: &str) -> Result<String, Fault> {
    catalog_row(ctx, path).await?["path"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(ended)
}

pub(super) async fn summaries(ctx: IpcContext, device: Option<&str>) -> Result<Value, Fault> {
    if let Some(device) = device {
        return Ok(client::session_summaries(device));
    }
    let copy = on_hub(|_, summaries| Ok(summaries(None))).await?;
    if !copy.is_null() {
        return Ok(copy);
    }
    let facts = summary_facts(ctx).await?;
    on_hub(move |_, summaries| Ok(summaries(Some(facts)))).await
}

pub async fn summary_facts(ctx: IpcContext) -> Result<Value, Fault> {
    let mut facts = pool_facts(ctx).await?;
    let mut rows = facts["summaries"]
        .as_array_mut()
        .map(std::mem::take)
        .unwrap_or_default();
    rows.retain(|row| row["tabId"].is_string());
    for row in &mut rows {
        if row["sessionPath"].as_str().is_none_or(str::is_empty) {
            row["sessionPath"] =
                json!(format!("tab:{}", row["tabId"].as_str().unwrap_or_default()));
        }
    }
    Ok(Value::Array(rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_checkout_uses_only_fresh_sources_and_propagates_storage_errors() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("agent-journals");
        let index = Binding {
            sessions_root: Some(file.clone()),
            profile: Some(dir.path().to_owned()),
            ..Default::default()
        };
        assert!(
            worker_folders_from(index.clone(), None, None)
                .unwrap()
                .is_empty()
        );
        std::fs::write(&file, "not a directory").unwrap();
        let page = |cwd: &str, fresh: bool, sources| {
            Some(Publication {
                at: Revision {
                    id: 1,
                    generation: 1,
                },
                fresh,
                copy: Some(Arc::new(Edition::new(
                    "1".into(),
                    vec![json!({"cwd":cwd})],
                    sources,
                ))),
            })
        };
        let stock = || page("stock", true, None);
        let native = |ready| page("native", true, Some(json!({"native":ready})));
        let mut folders = worker_folders_from(index.clone(), stock(), native(true)).unwrap();
        folders.sort();
        assert_eq!(folders, ["native", "stock"]);
        let stale = page("old", false, None);
        assert_eq!(
            worker_folders_from(index.clone(), stale, native(true))
                .unwrap_err()
                .code,
            "io"
        );
        assert_eq!(
            worker_folders_from(index, stock(), native(false))
                .unwrap_err()
                .code,
            "io"
        );
    }

    #[test]
    fn a_later_prompt_or_person_close_cancels_the_worker_close() {
        let mut rows = ["finished", "typed", "manual", "unknown"]
            .map(|path| json!({"path":path,"modified":"2026-12-26T00:00:00Z"}));
        let at = date_parse("2026-12-26T00:00:00Z", &Local).unwrap() as f64;
        worker_closes(
            &mut rows,
            &HashMap::from([
                ("finished", Some(at)),
                ("typed", Some(at - 1.0)),
                ("manual", None),
            ]),
        );
        assert_eq!(rows[0]["autoClosedChild"], true);
        assert_eq!(rows[1]["autoClosedChild"], false);
        assert_eq!(rows[2]["autoClosedChild"], false);
        assert!(rows[3].get("autoClosedChild").is_none());
    }

    #[test]
    fn live_identity_follows_a_saved_file_but_never_a_reused_tab_id() {
        let mut entry = Identity::default();
        let initial = label_lane(&mut entry, None);
        assert!(initial.0.starts_with("momo-live:"));
        assert_eq!(
            initial,
            label_lane(&mut entry, Some("momo-pending-example"))
        );
        assert_eq!(initial, label_lane(&mut entry, Some("saved")));
        let changed = label_lane(&mut entry, Some("other"));
        assert_ne!(initial.0, changed.0);
        let reopened = label_lane(&mut Identity::default(), Some("other"));
        assert_ne!(changed.0, reopened.0);
    }

    #[test]
    fn encoded_lengths_are_lazy_and_shared_without_sharing_a_mutable_ipc_result() {
        let row = json!({"path":"/한글","title":"a\nb\"c"});
        let edition = Arc::new(Edition::new(
            "host.1".into(),
            vec![row.clone(), json!({"path":"b"})],
            None,
        ));
        assert!(edition.lengths.get().is_none());
        let reader = Arc::clone(&edition);
        let mut scratch = Vec::new();
        let bytes = reader.row_bytes(0, &mut scratch).unwrap();
        assert_eq!(bytes, serde_json::to_vec(&row).unwrap().len());
        assert_eq!(scratch.len(), bytes);
        assert!(edition.lengths.get().unwrap()[1].get().is_none());
        let mut second = Vec::new();
        assert_eq!(edition.row_bytes(0, &mut second).unwrap(), bytes);
        assert!(second.is_empty(), "a retry must not encode the row again");
        let mut result = reader.into_value();
        result["sessions"][0]["title"] = json!("changed in the caller");
        assert_eq!(edition.sessions[0], row);
        assert_eq!(result["version"], "host.1");
        assert!(result.get("sources").is_none());
    }

    #[test]
    fn a_legacy_host_can_reply_with_unnumbered_rows_only_at_the_start() {
        let legacy = json!([
            {"path":"a","modified":"2026-11-01"},
            {"path":"b","modified":"2026-11-02","ownerDeviceId":"foreign"}
        ]);
        let rows = Pages::default()
            .add("host", legacy.clone())
            .unwrap()
            .unwrap();
        assert_eq!(rows["sessions"].as_array().unwrap().len(), 1);
        assert_eq!(rows["sessions"][0]["device"], "host");
        assert!(rows["hostVersion"].is_null());
        let mut pages = Pages::default();
        let first =
            json!({"version":"h.1","sessions":[{"path":"a","modified":"2026-11-01"}],"next":1});
        assert!(pages.add("host", first).unwrap().is_none());
        assert!(pages.add("host", legacy).is_err());
    }

    #[test]
    fn peer_pages_restart_on_a_new_edition_and_keep_only_that_hosts_rows() {
        let mut pages = Pages::default();
        let old = json!({"offset":0,"next":1,"version":"a.1","sessions":[{"path":"gone","modified":"2026-10-02"}]});
        assert!(pages.add("host", old).unwrap().is_none());
        assert_eq!(pages.request()["page"], json!({"offset":1,"version":"a.1"}));
        let first = json!({"offset":0,"next":1,"version":"a.2","sessions":[{"path":"old","modified":"2026-10-01"}]});
        assert!(pages.add("host", first).unwrap().is_none());
        let last = json!({"offset":1,"version":"a.2","sessions":[
            {"path":"foreign","ownerDeviceId":"other","modified":"2026-10-05"},
            {"path":"new","ownerDeviceId":"host","modified":"2026-10-03"}
        ],"sources":{"stock":true,"live":true,"native":false}});
        let copy = pages.add("host", last).unwrap().unwrap();
        assert_eq!(copy["hostVersion"], "a.2");
        assert_eq!(copy["sessions"].as_array().unwrap().len(), 2);
        assert_eq!(copy["sessions"][0]["path"], "new");
        assert_eq!(copy["sessions"][1]["device"], "host");
        assert_eq!(copy["sources"]["native"], false);
    }

    #[test]
    fn peer_pages_reject_nonadvancing_and_discontinuous_offsets() {
        let mut pages = Pages::default();
        for bad in [
            Value::Null,
            json!({"version":"s","sessions":[],"next":0}),
            json!({"version":"s","sessions":[],"offset":-1}),
        ] {
            assert!(pages.add("d", bad).is_err());
        }
        let first =
            json!({"version":"s","sessions":[{"path":"a","modified":"2026-10-01"}],"next":1});
        assert!(pages.add("d", first).unwrap().is_none());
        assert!(
            pages
                .add("d", json!({"offset":1,"version":"t","sessions":[]}))
                .is_err()
        );
    }

    #[test]
    fn stock_enrichment_precedes_duplicate_suppression_and_excludes_untrusted_fields() {
        let temp = tempfile::tempdir().unwrap();
        let index = Binding {
            index: Some("native-cold-index".into()),
            sessions_root: Some(temp.path().into()),
            ..Binding::default()
        };
        let mut rows = vec![
            json!({"id":"same","path":temp.path().join("old.jsonl"),"modified":"2026-10-01"}),
            json!({"id":"same","path":temp.path().join("new.jsonl"),"modified":"2026-09-01","ownerRef":"spoofed"}),
        ];
        project_stock(
            &mut rows,
            json!([{"row":1,"at":1800000000000_i64,"autoTitle":"Latest"}]),
        );
        let kept = labelled(&index, rows).unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0]["autoTitle"], "Latest");
        assert_eq!(kept[0]["status"], "unknown");
        assert!(kept[0].get("ownerRef").is_none());
        crate::sessions::INDEXES
            .relock()
            .remove("native-cold-index");
    }

    #[tokio::test]
    async fn simultaneous_pages_join_the_cold_scan_but_a_later_call_rechecks_storage() {
        let first = read("test-cold", async {
            tokio::task::yield_now().await;
            Ok(json!({"sessions":[{"path":"a"}]}))
        });
        let second = read("test-cold", async { panic!("duplicate scan") });
        let (a, b) = tokio::join!(biased; first,second);
        let first = a.unwrap();
        assert!(Arc::ptr_eq(&first, &b.unwrap()));
        let next = read("test-cold", async { Ok(json!({"sessions":[]})) })
            .await
            .unwrap();
        assert_ne!(first.version, next.version);
    }
}
