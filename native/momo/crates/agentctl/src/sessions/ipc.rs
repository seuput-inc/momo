//! Direct core IPC handlers for sessions and window-open channels
//! (15 channels, H(c), routed `tauri-shell -> momo-core`).

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use momo_base::relock::Relock;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use momo_base::repo_images;

use crate::agentctl::service::js;
mod lifecycle;
pub use lifecycle::resume_handoffs;
mod listing;
mod opening;
pub mod peer;
use crate::ipc::{Handled, IpcContext};
use crate::server::{Events, Fault, Registry, Reply, Scope};
#[cfg(feature = "test-support")]
pub use listing::read_shared;
pub use listing::{
    Identity, catalog_row, hosted_lanes, hosted_opening, install_publications, label_lane,
    summary_facts,
};
pub use opening::{
    bot_launch, native_resume, restore_folder, stock_file, stock_lease_params, stock_occupied,
    stored_folder,
};

#[cfg(test)]
type StockRequest = fn(&str, &Value) -> Result<Value, Fault>;

/// Inputs supplied by the desktop index, never by a page.
#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Binding {
    #[serde(skip)]
    profile: Option<PathBuf>,
    sessions_root: Option<PathBuf>,
    #[cfg(test)]
    #[serde(skip)]
    stock_request: Option<StockRequest>,
    scratch_root: Option<PathBuf>,
    device: Option<String>,
    index: Option<String>,
    default_cwd: Option<String>,
    process_cwd: Option<String>,
    bots: Option<Value>,
    control_port: Option<u64>,
    kinds: Option<PathBuf>,
    #[serde(skip)]
    events: Option<Events>,
}
static INDEX: Mutex<Option<Binding>> = Mutex::new(None);

/// Only the main pool, never a window or index supplied by a page.
type Cwd = fn(IpcContext, Option<String>) -> Handled;
type Owner = fn(String, Option<String>) -> Handled;
type RenamePeer = fn(String, String, String) -> Handled;
type PoolAction = fn(IpcContext, Value) -> Handled;
static POOL: OnceLock<(Cwd, Owner, RenamePeer, PoolAction)> = OnceLock::new();

async fn pool_action(ctx: IpcContext, action: Value) -> Result<Value, Fault> {
    let (_, _, _, run) = POOL
        .get()
        .ok_or_else(|| Fault::new("sessions_unavailable", "No session pool"))?;
    Ok(run(ctx, action).await?.unwrap_or_default())
}

pub fn start_desktop(events: Events, profile: &std::path::Path, cwd: &str, bots: Value) {
    // Bot homes and the session picker use the same service that owns the desktop's journals.
    *INDEX.relock() = Some(Binding {
        profile: Some(profile.to_owned()),
        control_port: Some(crate::agentctl::service::desktop::PORT),
        scratch_root: Some(profile.join("scratch")),
        #[cfg(test)]
        stock_request: None,
        sessions_root: Some(momo_base::fs::path::omp_agent_dir().join("sessions")),
        index: Some("desktop".into()),
        default_cwd: Some(cwd.into()),
        process_cwd: std::env::current_dir()
            .ok()
            .map(|p| p.to_string_lossy().into_owned()),
        kinds: Some(profile.join("session-kinds.json")),
        bots: Some(bots),
        events: Some(events),
        ..Binding::default()
    });
    // Also repair chats left by an earlier launch between the tombstone and the bot registry save.
    forget_deleted_bot_chats();
}

fn forget_deleted_bot_chats() {
    if let Some(port) = binding().control_port
        && let Ok(runtime) = crate::agentctl::runtime::runtime_of(port)
    {
        runtime.forget_deleted_bot_chats();
    }
}

pub fn install_pool(cwd: Cwd, owner: Owner, rename_peer: RenamePeer, run: PoolAction) {
    let _ = POOL.set((cwd, owner, rename_peer, run));
}

pub fn initial_cwd() -> Option<String> {
    binding().default_cwd
}

fn binding() -> Binding {
    INDEX.relock().clone().unwrap_or_default()
}

fn emit(name: &str, data: Value) {
    if let Some(events) = binding().events {
        events.send(name, &data);
    }
}

pub(crate) fn owner_changed() {
    if let Some(index) = binding().index {
        emit("sessions.nativeChanged", json!({"index":index}));
    }
}

/// The numbered stock index is shared with sidebar refreshes in main. Only its
/// folder projection is needed for project membership and search, never a title or prompt.
pub async fn session_folders(ctx: IpcContext) -> Result<Vec<SessionFolder>, Fault> {
    let rows = listing::list_known(ctx, true).await?;
    let mut folders: Vec<SessionFolder> = serde_json::from_value(rows).map_err(Fault::internal)?;
    super::deleted::retain_visible(&mut folders, |row| Some(&row.session_path));
    Ok(folders)
}

async fn local_cwd(ctx: IpcContext, payload: &Value) -> Result<Option<String>, Fault> {
    if payload["scope"] != "local" {
        return Ok(None);
    }
    if let Some((read, _, _, _)) = POOL.get()
        && let Some(Value::String(cwd)) = read(ctx, None).await?
    {
        return Ok(Some(cwd));
    }
    binding()
        .default_cwd
        .map(Some)
        .ok_or_else(|| Fault::new("sessions_unavailable", "No session index folder"))
}

impl Binding {
    fn resolve(&self, path: &str) -> String {
        momo_base::fs::path::resolve(
            cfg!(windows),
            path,
            self.process_cwd.as_deref().unwrap_or(""),
        )
    }

    fn stock_path(&self, path: &str) -> Result<String, Fault> {
        let path = self.resolve(path);
        if !absolute(&path)
            || !(path.ends_with(".jsonl")
                || (cfg!(windows) && path.to_ascii_lowercase().ends_with(".jsonl")))
        {
            return Err(Fault::new("invalid_session_path", "Invalid session path"));
        }
        Ok(path)
    }
}

fn require_file(path: &str) -> Result<(), Fault> {
    if crate::wsl_copy::reference::parse_ref(path).is_some() {
        return Err(Fault::new(
            "wsl_session_unavailable",
            "WSL session is not a stock session file",
        ));
    }
    Ok(())
}

fn movable(path: &str) -> Result<(), Fault> {
    require_file(path)?;
    if crate::schedules::rules::native_session_id(path) {
        return Err(Fault::new(
            "native_session_unsupported",
            "This session can't be moved to another project or computer",
        ));
    }
    Ok(())
}

async fn owner(path: &str, device: Option<&str>) -> Result<Option<Value>, Fault> {
    let (_, owner, _, _) = POOL
        .get()
        .ok_or_else(|| Fault::new("sessions_unavailable", "No session pool"))?;
    Ok(owner(path.to_owned(), device.map(str::to_owned))
        .await?
        .filter(|row| !row.is_null()))
}

async fn peer_scope(ctx: IpcContext, device: &str, scope: &str) -> Result<Value, Fault> {
    let mut params = json!({"scope":scope});
    if scope == "local"
        && let Some((read, _, _, _)) = POOL.get()
        && let Some(Value::String(cwd)) = read(ctx, Some(device.to_owned())).await?
    {
        params["cwd"] = cwd.into();
    }
    Ok(params)
}

pub(super) fn register(registry: &mut Registry) {
    registry.add("sessions.targets", |call| {
        Box::pin(async move {
            let rows = targets(call.params()?, None, call.scope).await?;
            Reply::json(&rows)
        })
    });
    registry.add("sessions.artwork", |call| {
        Box::pin(async move {
            let images = artwork(call.params()?, None, call.scope).await?;
            Reply::json(&images)
        })
    });
    listing::register(registry);
    registry.add("sessions.configure", |call| {
        Box::pin(async move {
            let mut binding: Binding = call.params()?;
            binding.events = Some(call.events);
            *INDEX.relock() = Some(binding);
            Reply::json(&())
        })
    });
}

pub fn ipc_board_open_window(ctx: IpcContext, _: Vec<Value>) -> Handled {
    Box::pin(async move {
        pool_action(ctx, json!({"action":"window","target":{"page":"board"}}))
            .await
            .map(Some)
    })
}

pub fn ipc_session_open_new_window(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let input = args.first().unwrap_or(&Value::Null);
        let device = device(input);
        let mut target = Map::new();
        if let Some(path) = input["sessionPath"].as_str() {
            if !path.is_empty() {
                if super::deleted::has(path, device) {
                    return Ok(Some(json!(false)));
                }
                if let Some(held) = owner(path, device).await? {
                    target.insert("ownerWindow".into(), held["winId"].clone());
                }
            }
            target.insert("sessionPath".into(), json!(path));
        }
        if let Some(device) = device {
            target.insert("device".into(), json!(device));
        }
        if let Some(kind @ ("agent" | "chat")) = input["kind"].as_str() {
            target.insert("kind".into(), json!(kind));
        }
        if let Some(cwd) = input["cwd"].as_str().filter(|cwd| !cwd.is_empty()) {
            target.insert("cwd".into(), json!(cwd));
        }
        let caller_cwd = match POOL.get() {
            Some((read, _, _, _)) => read(ctx.clone(), device.map(str::to_owned)).await?,
            None => None,
        };
        target.insert("callerCwd".into(), caller_cwd.unwrap_or_default());
        pool_action(ctx, json!({"action":"window","target":target}))
            .await
            .map(Some)
    })
}

pub fn ipc_sessions_artwork(_: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let payload = args.into_iter().next().unwrap_or(Value::Null);
        Ok(Some(
            artwork(
                serde_json::from_value(payload.clone()).map_err(Fault::invalid_params)?,
                device(&payload),
                Scope::detached(),
            )
            .await?,
        ))
    })
}

fn device(payload: &Value) -> Option<&str> {
    payload["device"].as_str().filter(|id| !id.is_empty())
}

/// A saved stock file or a native conversation id, the same admission for each mutation.
fn session_path(args: &[Value]) -> Result<&str, Fault> {
    args.first()
        .and_then(|p| p["sessionPath"].as_str())
        .filter(|path| path.ends_with(".jsonl") || crate::schedules::rules::native_session_id(path))
        .ok_or_else(|| Fault::new("invalid_session_path", "Invalid session path"))
}

/// Only the confirmed bot plan and the owning host's paired cleanup use this
/// policy. A regular page deletion cannot opt into best-effort cleanup.
pub async fn delete_bot_session(ctx: IpcContext, target: Value) -> Result<(), Fault> {
    let path = session_path(std::slice::from_ref(&target))?;
    lifecycle::delete(ctx, path, &target, true).await
}

pub fn ipc_sessions_delete(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let path = session_path(&args)?;
        lifecycle::delete(ctx, path, &args[0], false)
            .await
            .map_err(|error| {
                // The page receives only the exception message. Keep the
                // refusal actionable on both the host and its paired device.
                if error.code == "session_running" {
                    error.marked()
                } else {
                    error
                }
            })?;
        Ok(None)
    })
}

pub fn ipc_sessions_hand_off(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let path = session_path(&args)?;
        let named = js::trim(args[0]["device"].as_str().unwrap_or_default());
        let state = crate::remote::ipc_get_state(ctx.clone(), vec![])
            .await?
            .unwrap_or_default();
        let host = state["hosts"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|row| row["deviceId"] == named || row["name"] == named)
            .and_then(|row| row["deviceId"].as_str())
            .filter(|id| !id.is_empty())
            .ok_or_else(|| {
                Fault::new(
                    "remote_unknown_device",
                    "No paired computer goes by that name",
                )
            })?;
        movable(path)?;
        lifecycle::hand_off(ctx, path, host).await.map(Some)
    })
}

/// The owner index and agent control consume the same summary changes. Only an opening
/// service may lack the first snapshot. In that case use the ordinary summaries read.
pub async fn hosted_holds(ctx: IpcContext, path: &str) -> Result<bool, Fault> {
    use crate::agentctl::service::{instance, types::SessionSummary};
    if path.starts_with("tab:") {
        return Ok(false);
    }
    let port = INDEX
        .relock()
        .as_ref()
        .and_then(|binding| binding.control_port);
    if let Some(port) = port
        && let Ok(control) = instance(port)
    {
        let state = control.host.state();
        if state.summaries_known(None) {
            return Ok(state
                .summaries(None)
                .iter()
                .any(|s| s.session_path == path && s.is_hosted()));
        }
    }
    let Some(whole) = ipc_sessions_summaries(ctx, vec![]).await? else {
        return Ok(false);
    };
    let rows: Vec<SessionSummary> =
        serde_json::from_value(whole["sessions"].clone()).map_err(Fault::internal)?;
    Ok(rows.iter().any(|s| s.session_path == path && s.is_hosted()))
}

/// SessionLinksParams. True for a read, false for an accepted edit.
fn link_command(command: &Value) -> Result<bool, Fault> {
    let invalid = || Fault::new("invalid_params", "Invalid session link command");
    let fields = command.as_object().ok_or_else(invalid)?;
    let valid = |v: &Value| v.as_str().is_some_and(|s| !s.is_empty() && valid_path(s));
    match command["type"].as_str() {
        Some("session_links")
            if fields
                .keys()
                .all(|k| matches!(k.as_str(), "type" | "sessionPath"))
                && command.get("sessionPath").is_none_or(valid) =>
        {
            Ok(true)
        }
        Some("session_link_add" | "session_link_remove")
            if fields.len() == 3 && valid(&command["sessionPath"]) && valid(&command["url"]) =>
        {
            Ok(false)
        }
        _ => Err(invalid()),
    }
}

pub fn ipc_sessions_links(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let payload = args.first().unwrap_or(&Value::Null);
        let command = &payload["command"];
        let read = link_command(command)?;
        if let Some(device) = device(payload) {
            return crate::remote::devices::host_call::request(
                device,
                "sessions.links",
                json!({"command":command}),
                None,
            )
            .await
            .map(Some);
        }
        let dir = ctx
            .user_data
            .ok_or_else(|| Fault::new("sessions_unavailable", "No session link store"))?;
        let command = command.clone();
        let reply = super::blocking(move || super::links::local(&dir, &command)).await?;
        if !read {
            emit("sessions.linksChanged", Value::Null);
        }
        Ok(Some(reply))
    })
}

/// Stock rows and their live folder facts, before owner history is folded in. Null means the
/// index could not be read, so callers must retain the last known registrations.
pub(crate) fn list_known(ctx: IpcContext) -> Handled {
    Box::pin(async move { listing::list_known(ctx, false).await.map(Some) })
}

pub fn ipc_sessions_list(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let payload = args.first().unwrap_or(&Value::Null);
        // A versioned list and the global copy share the same publication with every window.
        if payload["versioned"] != true
            && payload["scope"] == "local"
            && let Some(device) = device(payload)
        {
            let params = peer_scope(ctx, device, "local").await?;
            let rows =
                crate::remote::devices::host_call::request(device, "sessions.list", params, None)
                    .await?;
            let Value::Array(mut rows) = rows else {
                return Err(Fault::new("port_error", "Expected a session list"));
            };
            for row in &mut rows {
                let fields = row
                    .as_object_mut()
                    .ok_or_else(|| Fault::new("port_error", "Expected a session row"))?;
                fields.insert("device".into(), json!(device));
            }
            return Ok(Some(Value::Array(rows)));
        }
        // Keep the numbered publication intact. Unversioned local rows also
        // consult the tombstones, which can change while the read is pending.
        let device = device(payload);
        let mut list = listing::list(ctx.clone(), device).await?;
        if payload["versioned"] == true {
            return Ok(Some(list));
        }
        let Value::Array(mut rows) = list["sessions"].take() else {
            return Err(Fault::new("port_error", "Expected a session list"));
        };
        if device.is_none() {
            let index = binding();
            if let Some(cwd) = local_cwd(ctx, payload).await? {
                let dir = index.resolve(&cwd);
                rows.retain(|row| row["cwd"].as_str().is_some_and(|p| index.resolve(p) == dir));
            }
            super::deleted::retain_visible(&mut rows, |row| row["path"].as_str());
        }
        Ok(Some(Value::Array(rows)))
    })
}

pub fn ipc_sessions_messages(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let payload = args.first().unwrap_or(&Value::Null);
        let path = payload["sessionPath"]
            .as_str()
            .ok_or_else(|| Fault::new("port_error", "A session path is required."))?;
        if let Some(device) = device(payload) {
            let params = serde_json::json!({"sessionPath": path});
            return Ok(Some(
                crate::remote::devices::host_call::request(
                    device,
                    "sessions.messages",
                    params,
                    None,
                )
                .await?,
            ));
        }
        messages(ctx, path, vec![]).await.map(Some)
    })
}

async fn messages(ctx: IpcContext, path: &str, hidden: Vec<String>) -> Result<Value, Fault> {
    // Only the hosted-tab registry owns transient live aliases. It supplies
    // a path, never transcript contents and never the trusted storage root.
    let live;
    let path = if path.starts_with("momo-live:") {
        live = listing::catalog_lane(ctx.clone(), path).await?;
        &live
    } else {
        path
    };
    if hidden.iter().any(|hidden| hidden == path)
        || (!hidden.is_empty() && opening::stock_file(path) && hidden_stock(&hidden, path))
    {
        return Err(Fault::new(
            "session_hidden",
            "The user hid that session from agents.",
        ));
    }
    require_file(path)?;
    let index = binding();
    if path.starts_with("momo-journal:") {
        let (Some(profile), Some(bots)) = (&ctx.user_data, index.bots) else {
            return Err(Fault::new(
                "sessions_unavailable",
                "Native session journal root unavailable",
            ));
        };
        let input = serde_json::from_value(
            json!({"profile":profile,"bots":bots,"sessionRef":path, "hidden":hidden}),
        )
        .map_err(Fault::invalid_params)?;
        let messages = super::blocking(move || super::catalog::history(input)).await?;
        return Ok(Value::Array(messages));
    }
    // A restored worker must prove from the same journal that nobody
    // took it over before retirement can delete it.
    let path = opening::local_file(path, cfg!(windows))
        .ok_or_else(|| Fault::new("invalid_session_path", "Invalid session path"))?;
    let Some(index) = lifecycle::stock_index(index, ctx.user_data.as_deref(), &path)? else {
        return Ok(json!([]));
    };
    let mut messages = stock(&index, "sessions.messages", &path, None).await?;
    let mut prior = earlier_messages(&path, None, &hidden).await?;
    if let Some(rows) = messages.as_array_mut() {
        prior.append(rows);
    }
    Ok(Value::Array(prior))
}

/// The owner resolves every prior segment from its own registry. This is
/// display history only: the model's get_messages never comes through here.
pub async fn earlier_messages(
    path: &str,
    cwd: Option<&str>,
    hidden: &[String],
) -> Result<Vec<Value>, Fault> {
    let index = binding();
    let (Some(profile), Some(storage)) = (&index.profile, &index.bots) else {
        return Ok(vec![]);
    };
    let Some(bot) = super::bot_history::chain(profile, storage, path, cwd) else {
        return Ok(vec![]);
    };
    let mut history = vec![];
    for old in bot.predecessors(path) {
        if super::deleted::has(&old, None) || hidden.contains(&old) || hidden_stock(hidden, &old) {
            continue;
        }
        let mut rows = if opening::stock_file(&old) {
            if !crate::agentctl::runtime::owned_stock_chat(&bot, &old) {
                continue;
            }
            let Some(own) = lifecycle::stock_index(index.clone(), Some(profile), &old)? else {
                continue;
            };
            let mut read = stock(&own, "sessions.messages", &old, None).await?;
            read.as_array_mut().map(std::mem::take).unwrap_or_default()
        } else {
            let Some(handle) = super::bot_history::owned_native(profile, &bot, &old) else {
                continue;
            };
            let Some(id) = crate::agent::AdapterRegistry::journal_id(handle.backend, &old) else {
                continue;
            };
            let store = crate::agent::journal::JournalStore::new(profile.join("agent-journals"));
            let Some(header) = store.header(&id).ok().flatten() else {
                continue;
            };
            if super::catalog::journal_hidden(
                hidden,
                &super::journal_ref(handle.backend, &id),
                &header,
            ) {
                continue;
            }
            super::catalog::read_history(&store, &header)?
        };
        // Entry ids belong to one journal. Distinguish identically numbered
        // entries in different segments without exposing file paths as ids.
        let prefix = crate::agentctl::journal::attachments::sha256_hex(old.as_bytes());
        for (n, row) in rows.iter_mut().enumerate() {
            if row.is_object() {
                row["entryId"] = json!(format!("prior-{prefix}-{n}"));
            }
        }
        history.append(&mut rows);
    }
    Ok(history)
}

fn hidden_stock(hidden: &[String], file: &str) -> bool {
    use crate::agentctl::service::host::canonical_local_path_key;
    let key = canonical_local_path_key(file);
    hidden.iter().any(|p| canonical_local_path_key(p) == key)
}

/// The default stock index does not scan isolated accounts. For retirement
/// only, recover one known local worker by its exact file, never by guessing
/// a directory from a UUID. An unreadable or hidden session stays put.
pub(crate) async fn isolated_worker(
    path: &str,
) -> Option<(
    crate::agentctl::service::types::StoredSession,
    Vec<crate::agentctl::service::types::AgentMessage>,
)> {
    let path = opening::local_file(path, cfg!(windows))?;
    let index = binding();
    let profile = index.profile.clone()?;
    let root = index.sessions_root.clone();
    let index = lifecycle::stock_index(index, Some(&profile), &path).ok()??;
    if index.sessions_root == root || super::deleted::has(&path, None) {
        return None;
    }
    let row = opening::stock_row(&index, &path).await.ok()??;
    let cwd = row["cwd"].as_str().filter(|cwd| absolute(cwd))?.to_owned();
    let id = row["id"].as_str()?;
    if crate::agentctl::service::text::saved_id_of_path(Some(&path)).as_deref() != Some(id) {
        return None;
    }
    let bots = index.bots.clone()?;
    let file = path.clone();
    let folder = cwd.clone();
    let visible = super::blocking(move || {
        let hidden = peer::hidden_paths(&profile.join("prefs.json").to_string_lossy())?;
        if hidden_stock(&hidden, &file) {
            return Ok(false);
        }
        super::catalog::worker_visible(profile, bots, &file, &folder)
    })
    .await
    .ok()?;
    if !visible || listing::hosted_opening(&path) || !lifecycle::hosted(&path).is_empty() {
        return None;
    }
    let index = lifecycle::stock_index(index.clone(), index.profile.as_deref(), &path).ok()??;
    let messages = stock(&index, "sessions.messages", &path, None).await.ok()?;
    Some((
        crate::agentctl::service::types::StoredSession {
            id: id.into(),
            path,
            cwd,
            title: row["title"].as_str().unwrap_or_default().into(),
            ..Default::default()
        },
        serde_json::from_value(messages).ok()?,
    ))
}

fn stock_unavailable() -> Fault {
    Fault::new(
        "sessions_unavailable",
        "Stock session storage is not connected",
    )
}

fn stock_params(index: &Binding, path: &str) -> Result<Value, Fault> {
    let root = index.sessions_root.as_ref().ok_or_else(stock_unavailable)?;
    Ok(json!({"sessionsRoot":root,"sessionPath":path}))
}

/// Stock operations run paths() in stock-helper/sessions.ts. It checks
/// canonical containment, symlink leaves and dangling ancestors before opening.
async fn stock(
    index: &Binding,
    method: &str,
    path: &str,
    cwd: Option<&str>,
) -> Result<Value, Fault> {
    let mut params = stock_params(index, path)?;
    if let Some(cwd) = cwd {
        params["cwd"] = json!(cwd);
    }
    #[cfg(test)]
    if let Some(request) = index.stock_request {
        return request(method, &params);
    }
    let (host, events) = crate::stock::desktop().ok_or_else(stock_unavailable)?;
    crate::stock::request_in_process(&events, host, method, &params, Duration::from_secs(30))
        .await
        .map_err(|fault| {
            if fault.message == "Invalid session path" {
                Fault::new("invalid_session_path", fault.message)
            } else if fault.code.starts_with("stock_") {
                Fault::new("port_error", fault.message)
            } else {
                fault
            }
        })
}

pub fn ipc_sessions_move(_: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let path = session_path(&args)?;
        let device = device(&args[0]);
        let cwd = args[0]["cwd"]
            .as_str()
            .filter(|cwd| device.is_some() || absolute(cwd))
            .ok_or_else(|| Fault::new("not_absolute_path", "Not an absolute path"))?;
        movable(path)?;
        if owner(path, device).await?.is_some() {
            return Err(Fault::new(
                "session_open_in_tab",
                "Session is open in a tab",
            ));
        }
        if let Some(device) = device {
            let moved = crate::remote::devices::host_call::request(
                device,
                "sessions.move",
                json!({"sessionPath":path,"cwd":cwd}),
                None,
            )
            .await?;
            emit("sessions.hostStale", json!({"device":device}));
            return Ok(Some(moved));
        }
        let index = binding();
        let name = index
            .index
            .clone()
            .ok_or_else(|| Fault::new("sessions_unavailable", "No session index"))?;
        let source = index.stock_path(path)?;
        let target = index.resolve(cwd);
        if !tokio::fs::metadata(&target).await.is_ok_and(|m| m.is_dir()) {
            return Err(Fault::new(
                "not_a_directory",
                format!("Not a directory: {target}"),
            ));
        }
        let answer = stock(&index, "sessions.move", &source, Some(&target)).await?;
        let moved = answer["sessionPath"]
            .as_str()
            .ok_or_else(|| Fault::new("port_error", "Expected a moved session path"))?;
        super::forget_text(super::ChangedPaths {
            index: name.clone(),
            paths: vec![source, moved.to_owned()],
        });
        emit("sessions.changed", json!({"index":name,"names":null}));
        Ok(Some(json!(moved)))
    })
}

pub fn ipc_sessions_pull_request(_: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let payload = args.first().unwrap_or(&Value::Null);
        let (Some(root), Some(branch)) = (payload["root"].as_str(), payload["branch"].as_str())
        else {
            return Err(Fault::new("invalid_params", "Invalid checkout or branch"));
        };
        if !absolute(root)
            || !valid_path(root)
            || !(1..=255).contains(&branch.encode_utf16().count())
        {
            return Err(Fault::new("invalid_params", "Invalid checkout or branch"));
        }
        let Some(device) = device(payload) else {
            // github.ts parseGithubRequest's positional word, after SessionPullRequestParams.
            let branch = js::trim(branch);
            if branch.starts_with('-')
                || !(1..=250).contains(&js::len16(branch))
                || branch.contains(js::is_space)
            {
                return Err(Fault::new(
                    "github_failed",
                    "Invalid GitHub request: invalid branch",
                ));
            }
            return momo_base::gh::session_pull_request(root, branch)
                .await
                .map(Some);
        };
        crate::remote::devices::host_call::request(
            device,
            "sessions.pullRequest",
            json!({"root":root,"branch":branch}),
            None,
        )
        .await
        .map(Some)
    })
}

pub fn ipc_sessions_rename(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let path = session_path(&args)?;
        let payload = &args[0];
        require_file(path)?;
        let name = js::trim(payload["name"].as_str().unwrap_or_default());
        if name.is_empty() {
            return Err(Fault::new(
                "session_name_empty",
                "Session name cannot be empty",
            ));
        }
        if !crate::agent::journal::usable_session_title(name) {
            return Err(Fault::new("invalid_session_title", "Invalid session title"));
        }
        let Some(device) = device(payload) else {
            lifecycle::rename(ctx, path, name).await?;
            return Ok(None);
        };
        let (_, _, rename, _) = POOL
            .get()
            .ok_or_else(|| Fault::new("sessions_unavailable", "No session pool"))?;
        rename(path.to_owned(), device.to_owned(), name.to_owned()).await?;
        emit("sessions.hostStale", json!({"device":device}));
        Ok(None)
    })
}

pub fn ipc_sessions_search(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let payload = args.first().unwrap_or(&Value::Null);
        let Some(device) = device(payload) else {
            let query = payload["query"].as_str().unwrap_or_default();
            let index = binding();
            let cwd = local_cwd(ctx.clone(), payload)
                .await?
                .map(|p| index.resolve(&p));
            return search_local(ctx, query, index, cwd, &[]).await.map(Some);
        };
        let scope = if payload["scope"] == "local" {
            "local"
        } else {
            "global"
        };
        let mut params = peer_scope(ctx, device, scope).await?;
        params["query"] = json!(payload["query"].as_str().unwrap_or_default());
        let hits =
            crate::remote::devices::host_call::request(device, "sessions.search", params, None)
                .await?;
        // Older hosts return bare paths. Keep newer hosts' excerpts.
        let hits = hits
            .as_array()
            .ok_or_else(|| Fault::new("port_error", "Expected session search results"))?
            .iter()
            .map(|hit| match hit.as_str() {
                Some(path) => json!({"path": path}),
                None => hit.clone(),
            })
            .collect();
        Ok(Some(Value::Array(hits)))
    })
}

async fn search_local(
    ctx: IpcContext,
    query: &str,
    index: Binding,
    cwd: Option<String>,
    hidden: &[String],
) -> Result<Value, Fault> {
    let mut paths: Vec<_> = session_folders(ctx)
        .await?
        .into_iter()
        .filter(|row| {
            !hidden.contains(&row.session_path)
                && cwd
                    .as_ref()
                    .is_none_or(|cwd| index.resolve(&row.cwd) == *cwd)
        })
        .map(|row| row.session_path)
        .collect();
    let query = super::snippet::Query::Text(query.to_owned());
    let more = search_bot_history(&index, cwd.as_deref(), &query, hidden, &mut paths).await;
    let name = index
        .index
        .ok_or_else(|| Fault::new("sessions_unavailable", "No session index"))?;
    let mut hits = super::search_listed(
        super::SearchParams {
            index: name,
            paths,
            query,
            hidden: hidden.to_vec(),
        },
        Scope::detached(),
    )
    .await?;
    let mut seen = hits
        .iter()
        .map(|hit| hit.path.clone())
        .collect::<std::collections::HashSet<_>>();
    hits.extend(more.into_iter().filter(|hit| seen.insert(hit.path.clone())));
    // The snippet may end between UTF-16 units. This IPC route carries
    // a Value, while the helper's own wire can carry raw JSON escapes.
    let text = serde_json::to_string(&hits).map_err(Fault::internal)?;
    serde_json::from_str(&momo_base::json::whole_surrogates(&text)).map_err(Fault::internal)
}

/// A bot chat can outlive the stock index it started on. Use the host's
/// verified journal and isolated-account readers for those other segments.
async fn search_bot_history(
    index: &Binding,
    cwd: Option<&str>,
    query: &super::snippet::Query,
    hidden: &[String],
    paths: &mut Vec<String>,
) -> Vec<super::search::Hit> {
    let mut hits = vec![];
    let Some(profile) = index.profile.as_deref() else {
        return hits;
    };
    let Some(records) = index
        .bots
        .clone()
        .and_then(|v| serde_json::from_value::<crate::agentctl::journal::bots::BotStorage>(v).ok())
        .and_then(|storage| storage.records())
    else {
        return hits;
    };
    let tokens = query.tokens();
    if tokens.is_empty() {
        return hits;
    }
    let store = crate::agent::journal::JournalStore::new(profile.join("agent-journals"));
    let cache = std::sync::Arc::new(super::search::ContentCache::default());
    for owner in &records {
        if owner.superseded_sessions.is_empty()
            || owner.moving.is_some()
            || cwd.is_some_and(|dir| index.resolve(&owner.folder) != dir)
        {
            continue;
        }
        let mut bot = owner.clone();
        bot.project_saved(Some(profile));
        for (old, current) in &bot.superseded_sessions {
            if !bot.has_session(current)
                || bot.has_session(old)
                || [old, current].into_iter().any(|id| {
                    hidden.contains(id)
                        || hidden_stock(hidden, id)
                        || super::deleted::has(id, None)
                        || !super::bot_history::exclusive(&records, owner, id)
                })
            {
                continue;
            }
            paths.push(current.clone());
            if opening::stock_file(old) {
                if let Ok(Some(own)) = lifecycle::stock_index(index.clone(), Some(profile), old)
                    && own.sessions_root != index.sessions_root
                    && let Some(root) = own.sessions_root
                    && crate::agentctl::runtime::owned_stock_chat(owner, old)
                    && let Some(mut hit) = cache.search(&root, vec![old.clone()], query).await.pop()
                {
                    hit.path.clone_from(current);
                    hits.push(hit);
                }
            } else if let Some(handle) = super::bot_history::owned_native(profile, owner, old)
                && let Some(id) = handle.journal_id()
                && let Ok(Some(header)) = store.header(&id)
                && !super::catalog::journal_hidden(
                    hidden,
                    &super::journal_ref(handle.backend, &id),
                    &header,
                )
                && let Some(snippet) = super::catalog::journal_match(&store, &header, &tokens)
            {
                hits.push(super::search::Hit {
                    path: current.clone(),
                    snippet: serde_json::value::to_raw_value(&snippet).ok(),
                });
            }
        }
    }
    hits
}

pub fn ipc_sessions_stop(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let path = session_path(&args)?;
        if let Some(device) = device(&args[0]) {
            crate::remote::devices::host_call::request(
                device,
                "sessions.stop",
                serde_json::json!({"sessionPath": path}),
                Some(90_000),
            )
            .await?;
            return Ok(None);
        }
        lifecycle::stop(ctx, path).await?;
        Ok(None)
    })
}

pub fn ipc_sessions_summaries(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        listing::summaries(ctx, args.first().and_then(Value::as_str))
            .await
            .map(Some)
    })
}

pub fn ipc_sessions_targets(_: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let payload = args.into_iter().next().unwrap_or(Value::Null);
        Ok(Some(
            targets(
                serde_json::from_value(payload.clone()).map_err(Fault::invalid_params)?,
                device(&payload),
                Scope::detached(),
            )
            .await?,
        ))
    })
}

#[derive(Deserialize, Serialize)]
struct Targets {
    sessions: Vec<SessionFolder>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionFolder {
    pub session_path: String,
    pub cwd: String,
}

#[derive(Deserialize, Serialize)]
struct Artwork {
    roots: Vec<String>,
}

// The page and the link use the same limits (shared/session-target.ts, session-targets.ts).
fn valid_path(path: &str) -> bool {
    path.encode_utf16().take(4097).count() <= 4096
}

fn absolute(path: &str) -> bool {
    momo_base::fs::path::is_absolute(cfg!(windows), path)
}

async fn git_runner() -> Result<momo_base::run::Runner, Fault> {
    momo_base::git::project::default_git_runner()
        .await
        .ok_or_else(|| Fault::new("port_error", "git is not installed or not on PATH"))
}

async fn artwork(input: Artwork, device: Option<&str>, scope: Scope) -> Result<Value, Fault> {
    if input.roots.len() > 24 || input.roots.iter().any(|p| p.is_empty() || !valid_path(p)) {
        return Err(Fault::new(
            "invalid_params",
            "Invalid session artwork roots",
        ));
    }
    if let Some(device) = device {
        return crate::remote::devices::host_call::request(
            device,
            "sessions.artwork",
            json!(input),
            None,
        )
        .await;
    }
    let mut result = Map::new();
    let mut roots = Vec::new();
    for root in input.roots {
        result.insert(root.clone(), Value::Null);
        if absolute(&root) {
            roots.push(root);
        }
    }
    if !roots.is_empty() {
        let found = repo_images::shared()
            .artwork(roots, git_runner().await?, scope)
            .await?;
        if let Value::Object(images) = json!(found) {
            result.extend(images);
        }
    }
    Ok(Value::Object(result))
}

async fn targets(input: Targets, device: Option<&str>, scope: Scope) -> Result<Value, Fault> {
    if input.sessions.len() > 24
        || input.sessions.iter().any(|s| {
            s.session_path.is_empty() || !valid_path(&s.session_path) || !valid_path(&s.cwd)
        })
    {
        return Err(Fault::new(
            "invalid_params",
            "Invalid session target folders",
        ));
    }
    if let Some(device) = device {
        return crate::remote::devices::host_call::request(
            device,
            "sessions.targets",
            json!(input),
            None,
        )
        .await;
    }
    let mut result = Map::new();
    let mut queries = Vec::new();
    for row in input.sessions {
        result.insert(row.session_path.clone(), Value::Null);
        if absolute(&row.cwd) {
            let journal = (absolute(&row.session_path) && row.session_path.ends_with(".jsonl"))
                .then_some(&row.session_path);
            queries.push(
                serde_json::from_value(
                    json!({"key":row.session_path, "path":row.cwd, "session":journal}),
                )
                .map_err(Fault::internal)?,
            );
        }
    }
    if !queries.is_empty() {
        let found = repo_images::shared()
            .batch(queries, git_runner().await?, scope)
            .await?;
        if let Value::Object(rows) = json!(found) {
            for (key, row) in rows.into_iter().filter(|(_, row)| !row.is_null()) {
                let repo = &row["repository"];
                let mut target =
                    json!({"path":row["path"], "head":repo["head"], "repository":Value::Null});
                if !repo.is_null() {
                    target["repository"] = json!({"root":repo["root"], "name":row["project"]});
                    if let Some(owner) = repo["owner"].as_str().filter(|s| !s.is_empty()) {
                        target["repository"]["owner"] = json!(owner);
                    }
                }
                if let Some(image) = row.get("image") {
                    target["artwork"] = image.clone();
                }
                result.insert(key, target);
            }
        }
    }
    Ok(Value::Object(result))
}

#[cfg(test)]
pub(super) mod tests {

    use serde_json::json;

    use super::*;
    use crate::ipc::Caller;

    fn ctx() -> IpcContext {
        IpcContext {
            caller: Caller {
                key: "w3".into(),
                window: Some(3),
                conn_id: None,
                device_id: None,
                schedule_reservation_id: None,
                native_window: None,
            },
            user_data: None,
        }
    }

    #[tokio::test]
    async fn switched_bot_saved_history_search_and_deletion() {
        use crate::agentctl::journal::bots::{BotRecord, Bots};
        use std::fs;
        let _guard = crate::TEST_LOCK.lock().await;
        install_test_pool();
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().canonicalize().unwrap();
        let cwd = profile.join("custom");
        let root = profile.join("sessions");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&cwd).unwrap();
        let [a, b, c, d] = ["z-first", "middle", "current", "new"].map(|id| {
            root.join(format!("{id}.jsonl"))
                .to_string_lossy()
                .into_owned()
        });
        let mut rows = vec![];
        for (id, file, count) in [
            ("first", &a, 48),
            ("middle", &b, 1),
            ("current", &c, 1),
            ("new", &d, 1),
        ] {
            let mut lines = format!("{}\n", json!({"type":"session","id":id,"cwd":cwd}));
            for i in 0..count {
                lines.push_str(&format!("{}\n",json!({"type":"message","id":i.to_string(),"message":{"role":"user","content":format!("{id}-text-{i}")}})));
            }
            fs::write(file, lines).unwrap();
            rows.push(json!({"path":file,"cwd":cwd,"id":id}));
        }
        let file = profile.join("bots.json");
        let mut bots = Bots::new(Some(file.clone()));
        let mut bot = BotRecord {
            id: "ada".into(),
            name: "Ada".into(),
            folder: cwd.to_str().unwrap().into(),
            home: Some(d.clone()),
            sessions: vec![a.clone(), d.clone()],
            ..Default::default()
        };
        bot.continue_session(&a, &b);
        bot.continue_session(&b, &c);
        let shared = root.join("shared.jsonl");
        fs::copy(&a, &shared).unwrap();
        let shared = shared.to_string_lossy().into_owned();
        bot.superseded_sessions.insert(shared.clone(), c.clone());
        bots.add(BotRecord {
            id: "other".into(),
            name: "Other".into(),
            folder: profile.display().to_string(),
            sessions: vec![shared.clone()],
            ..Default::default()
        });
        bots.add(bot);
        let mut owner = ctx();
        owner.user_data = Some(profile.clone());
        let index = "switch-history";
        let config = Binding {
            profile: Some(profile.clone()),
            sessions_root: Some(root.clone()),
            index: Some(index.into()),
            bots: Some(json!({"root":profile.join("bots"),"file":file})),
            stock_request: Some(|method, params| {
                let path = PathBuf::from(params["sessionPath"].as_str().unwrap());
                if method == "sessions.delete" {
                    if path.file_name().unwrap() == "middle.jsonl"
                        && path.with_extension("blocked").exists()
                    {
                        return Err(Fault::new("io", "refused for test"));
                    }
                    fs::remove_file(path).map_err(Fault::io)?;
                    return Ok(Value::Null);
                }
                assert_eq!(method, "sessions.messages");
                Ok(Value::Array(
                    fs::read_to_string(path)
                        .map_err(Fault::io)?
                        .lines()
                        .skip(1)
                        .map(|s| serde_json::from_str::<Value>(s).unwrap()["message"].clone())
                        .collect(),
                ))
            }),
            ..Default::default()
        };
        let previous = INDEX.relock().replace(config.clone());
        let listed = |rows: &[Value]| {
            let reply = super::super::listed(
                serde_json::from_value(
                    json!({"index":index,"bots":config.bots,"root":root,"rows":rows}),
                )
                .unwrap(),
            )
            .unwrap();
            serde_json::from_str::<Value>(reply.result.get()).unwrap()["listed"].clone()
        };
        let shown = listed(&rows);
        let result = messages(owner.clone(), &c, vec![]).await;
        let paired =
            peer::request(owner.clone(), "sessions.messages", json!({"sessionPath":c})).await;
        let restricted = messages(owner.clone(), &c, vec![a.clone()]).await;
        let hits = super::super::search_listed(
            super::super::SearchParams {
                index: index.into(),
                paths: vec![c.clone(), d.clone()],
                query: super::super::snippet::Query::Text("first-text-0".into()),
                hidden: vec![],
            },
            Scope::detached(),
        )
        .await
        .unwrap();
        let hits = serde_json::to_value(hits).unwrap();
        let block = PathBuf::from(&b).with_extension("blocked");
        fs::write(&block, "").unwrap();
        let first = worker_delete(&profile, json!({"sessionPath":c})).await;
        let retryable = first.is_err() && PathBuf::from(&c).exists() && PathBuf::from(&b).exists();
        fs::remove_file(block).unwrap();
        let second = worker_delete(&profile, json!({"sessionPath":c})).await;
        *INDEX.relock() = previous;
        let messages = result.unwrap();
        assert_eq!(paired.unwrap(), messages);
        assert_eq!(restricted.unwrap().as_array().unwrap().len(), 2);
        let count = messages.as_array().unwrap().len();
        assert_eq!(
            (
                shown.as_array().unwrap().len(),
                count,
                hits[0]["path"].as_str(),
                retryable
            ),
            (2, 50, Some(c.as_str()), true)
        );
        assert_eq!(messages[0]["content"], "first-text-0");
        assert_eq!(messages[48]["content"], "middle-text-0");
        assert_eq!(messages[49]["content"], "current-text-0");
        second.unwrap();
        assert!([a, b, c].iter().all(|path| !PathBuf::from(path).exists()));
        assert!(PathBuf::from(d).exists());
        assert!(PathBuf::from(shared).exists());
    }

    #[tokio::test]
    async fn switched_bot_prior_native_journal_is_read_searchable_and_removed_with_its_chat() {
        use crate::agent::{
            BackendId, DirectApiProvider,
            backends::direct_api::ConversationMessage,
            journal::{JournalEntry, JournalHeader, JournalStore},
        };
        let _guard = crate::TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path();
        let backend = BackendId::DirectApi(DirectApiProvider::OpenAi);
        let id = "828703b2-c7c1-46fb-887c-a78fe6760880";
        let old = format!("direct:{id}");
        let store = JournalStore::new(profile.join("agent-journals"));
        let mut header = JournalHeader::new(id, backend);
        header.cwd = Some(profile.into());
        let journal = store.create_new(&header).unwrap();
        store
            .append_entry(
                id,
                &JournalEntry::Message {
                    seq: 1,
                    timestamp_ms: 1,
                    message: ConversationMessage::user("only in the original"),
                },
            )
            .unwrap();
        let current = profile.join("current.jsonl").to_string_lossy().into_owned();
        std::fs::write(
            &current,
            format!(
                "{}\n{}\n",
                json!({"type":"session","id":"next","cwd":profile}),
                json!({"type":"message","message":{"role":"user","content":"next"}})
            ),
        )
        .unwrap();
        let file = profile.join("bots.json");
        std::fs::write(&file,json!([{"id":"ada","name":"Ada","folder":profile,"home":current,"sessions":[current],"supersededSessions":{(old.clone()):current}}]).to_string()).unwrap();
        let index = Binding {
            profile: Some(profile.into()),
            bots: Some(json!({"root":profile.join("bots"),"file":file})),
            sessions_root: Some(profile.into()),
            stock_request: Some(|method, params| {
                assert_eq!(method, "sessions.delete");
                std::fs::remove_file(params["sessionPath"].as_str().unwrap()).map_err(Fault::io)?;
                Ok(Value::Null)
            }),
            ..Default::default()
        };
        let previous = INDEX.relock().replace(index.clone());
        let rows = earlier_messages(&current, profile.to_str(), &[]).await;
        let hits = search_bot_history(
            &index,
            None,
            &super::super::snippet::Query::Text("original".into()),
            &[],
            &mut vec![],
        )
        .await;
        let removed = worker_delete(profile, json!({"sessionPath":current})).await;
        *INDEX.relock() = previous;
        assert_eq!(rows.unwrap().len(), 1);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, current);
        removed.unwrap();
        assert!(!journal.exists());
        assert!(!PathBuf::from(current).exists());
    }

    #[tokio::test]
    async fn paired_tab_opens_stock_chats_in_the_owners_omp_account() {
        use std::path::Path;

        let _guard = crate::TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path();
        let mut owner = ctx();
        owner.user_data = Some(profile.into());
        owner.caller.device_id = Some("phone".into());
        let default = profile.join("default/sessions");
        let account = profile
            .join("accounts")
            .join("omp")
            .join("acc_123")
            .join("sessions");
        let cwd = profile.join("bots").join("도우미");
        let file = account.join("--bots-도우미--").join("chat.jsonl");
        let ordinary = default.join("repo/chat.jsonl");
        std::fs::create_dir_all(&cwd).unwrap();
        for path in [&file, &ordinary] {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let header = json!({"type":"session","cwd":cwd,"id":"chat"});
            std::fs::write(path, header.to_string()).unwrap();
        }
        let previous = INDEX.relock().replace(Binding {
            profile: Some(profile.into()),
            sessions_root: Some(default),
            stock_request: Some(|method, params| {
                assert_eq!(method, "sessions.list_directory");
                let file = Path::new(params["sessionPath"].as_str().unwrap());
                let root = Path::new(params["sessionsRoot"].as_str().unwrap());
                if !file.starts_with(root) {
                    return Err(Fault::new("invalid_session_path", "Invalid session path"));
                }
                let mut row: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
                row["path"] = json!(file);
                Ok(json!([row]))
            }),
            ..Default::default()
        });
        let probe = |method, file: &Path| {
            peer::request(
                owner.clone(),
                method,
                json!({"sessionPath":file,"sessionsRoot":profile}),
            )
        };
        let kind = probe("sessions.kindFor", &file).await;
        let folder = probe("sessions.folder", &file).await;
        let local = stored_folder(&owner, file.to_str().unwrap()).await;
        let lease = stock_lease_params(file.to_str().unwrap(), true).await;
        let missing = profile.join("accounts/omp/acc_missing/sessions/p/chat.jsonl");
        let removed = stock_lease_params(missing.to_str().unwrap(), false).await;
        let ordinary = probe("sessions.kindFor", &ordinary).await;
        let outside = probe("sessions.kindFor", &profile.join("elsewhere/chat.jsonl")).await;
        let sibling = probe(
            "sessions.kindFor",
            &account.with_file_name("sessions-evil").join("chat.jsonl"),
        )
        .await;
        let traversal = probe("sessions.kindFor", &account.join("../sessions/chat.jsonl")).await;
        *INDEX.relock() = previous;

        assert_eq!(kind.unwrap(), "agent");
        assert_eq!(
            folder.unwrap(),
            json!({"folder":cwd,"missing":false,"saved":null})
        );
        assert_eq!(local.unwrap()["folder"], json!(cwd));
        assert_eq!(
            lease.unwrap(),
            json!({"sessionsRoot":account,"sessionPath":file,"requireFreeLease":true})
        );
        assert_eq!(removed.unwrap_err().code, "invalid_session_path");
        assert_eq!(ordinary.unwrap(), "agent");
        assert_eq!(outside.unwrap_err().code, "invalid_session_path");
        assert_eq!(sibling.unwrap_err().code, "invalid_session_path");
        assert_eq!(traversal.unwrap_err().code, "invalid_params");
    }

    #[tokio::test]
    async fn session_row_queries_return_empty_slots_and_admit_before_forwarding() {
        let rows = json!({"sessions":[{"sessionPath":"tab:a","cwd":"relative"}]});
        assert_eq!(
            ipc_sessions_targets(ctx(), vec![rows.clone()])
                .await
                .unwrap(),
            Some(json!({"tab:a":null}))
        );
        assert_eq!(
            ipc_sessions_artwork(ctx(), vec![json!({"roots":["relative"]})])
                .await
                .unwrap(),
            Some(json!({"relative":null}))
        );
        let mut remote = rows;
        remote["device"] = json!("missing");
        assert_eq!(
            ipc_sessions_targets(ctx(), vec![remote])
                .await
                .unwrap_err()
                .code,
            "remote_unknown_device"
        );
        assert_eq!(
            ipc_sessions_artwork(
                ctx(),
                vec![json!({"roots":vec!["x";25], "device":"missing"})]
            )
            .await
            .unwrap_err()
            .code,
            "invalid_params"
        );
        assert_eq!(
            ipc_sessions_targets(
                ctx(),
                vec![json!({"sessions":[{"sessionPath":"","cwd":"x"}], "device":"missing"})]
            )
            .await
            .unwrap_err()
            .code,
            "invalid_params"
        );
        assert_eq!(
            ipc_sessions_search(ctx(), vec![json!({"query":"text", "device":"missing"})])
                .await
                .unwrap_err()
                .code,
            "remote_unknown_device"
        );
    }

    #[tokio::test]
    async fn rejects_invalid_mutations_and_routes_peer_messages_without_main() {
        for route in [
            ipc_sessions_stop,
            ipc_sessions_delete,
            ipc_sessions_rename,
            ipc_sessions_move,
        ] {
            for path in [json!(null), json!("../other"), json!("momo-wsl:opaque")] {
                let fault = route(ctx(), vec![json!({"sessionPath": path})])
                    .await
                    .unwrap_err();
                assert_eq!(fault.code, "invalid_session_path");
            }
        }
        let moved = ipc_sessions_move(
            ctx(),
            vec![json!({"sessionPath":"native-1","cwd":"relative"})],
        );
        assert_eq!(moved.await.unwrap_err().code, "not_absolute_path");
        for path in [
            "momo-wsl:0123456789abcdef0123456789abcdef",
            "MOMO-WSL:../bad.jsonl",
        ] {
            let messages = ipc_sessions_messages(ctx(), vec![json!({"sessionPath":path})]);
            assert_eq!(messages.await.unwrap_err().code, "wsl_session_unavailable");
        }
        for branch in ["--help", "  ", "has space"] {
            let pr =
                ipc_sessions_pull_request(ctx(), vec![json!({"root":"/repo","branch":branch})]);
            assert_eq!(pr.await.unwrap_err().code, "github_failed");
        }
        let messages = ipc_sessions_messages(ctx(), vec![json!({"device": "missing"})]);
        assert_eq!(
            messages.await.unwrap_err().message,
            "A session path is required."
        );
        let messages = ipc_sessions_messages(
            ctx(),
            vec![json!({"device": "missing", "sessionPath":"/s/a.jsonl"})],
        );
        assert_eq!(messages.await.unwrap_err().code, "remote_unknown_device");
    }

    #[tokio::test]
    async fn local_link_reads_keep_literal_session_keys_and_check_commands_before_routing() {
        let _guard = crate::TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = ctx();
        ctx.user_data = Some(dir.path().into());
        let rows = json!({"/a.b/c.jsonl":[{"url":"https://example.org","kind":"url"}],"/other":[]});
        crate::prefs::replace(
            &dir.path().join("session-links.json").to_string_lossy(),
            rows.as_object().unwrap().clone(),
        )
        .unwrap();
        let read = |command| ipc_sessions_links(ctx.clone(), vec![json!({"command":command})]);
        assert_eq!(
            read(json!({"type":"session_links"})).await.unwrap(),
            Some(rows.clone())
        );
        assert_eq!(
            read(json!({"type":"session_links","sessionPath":"/a.b/c.jsonl"}))
                .await
                .unwrap(),
            Some(json!({"/a.b/c.jsonl":rows["/a.b/c.jsonl"]}))
        );
        assert_eq!(
            read(json!({"type":"session_links","sessionPath":"missing"}))
                .await
                .unwrap(),
            Some(json!({}))
        );
        let add = json!({"type":"session_link_add","sessionPath":"/a.b/c.jsonl","url":"https://EXAMPLE.org/a/b/pull/7"});
        let link = read(add).await.unwrap().unwrap();
        assert_eq!(link["kind"], "pr");
        assert_eq!(link["url"], "https://example.org/a/b/pull/7");
        let remove = json!({"type":"session_link_remove","sessionPath":"/a.b/c.jsonl","url":"https://example.org/a/b/pull/7"});
        assert_eq!(
            read(remove).await.unwrap(),
            Some(rows["/a.b/c.jsonl"].clone())
        );
        assert_eq!(
            read(json!({"type":"session_link_add","sessionPath":"/s","url":"http://bad"}))
                .await
                .unwrap_err()
                .code,
            "invalid_link"
        );
        for command in [
            json!({"type":"session_links","all":true}),
            json!({"type":"session_link_add","url":"x"}),
            json!({"type":"other"}),
        ] {
            assert_eq!(read(command).await.unwrap_err().code, "invalid_params");
        }
    }

    fn install_test_pool() {
        install_pool(
            |_, _| Box::pin(async { Ok(Some(json!("/repo"))) }),
            |path, _| {
                Box::pin(async move {
                    Ok((path == "/s/a.jsonl").then(|| json!({"tabId":"a","winId":3})))
                })
            },
            |_, device, name| {
                Box::pin(async move {
                    assert_eq!((device.as_str(), name.as_str()), ("peer", "Name"));
                    Ok(None)
                })
            },
            |_, action| {
                Box::pin(async move {
                    if action["action"] == "inspect" && action["sessionPath"] == "/s/busy.jsonl" {
                        return Ok(Some(json!({"busy":true})));
                    }
                    if matches!(action["action"].as_str(), Some("inspect" | "close")) {
                        return Ok(None);
                    }
                    if action["action"] == "listingFacts" {
                        return Ok(Some(json!({"lanes": [], "held": []})));
                    }
                    assert_eq!(action["action"], "window");
                    let target = &action["target"];
                    assert!(target["page"] == "board" || target["callerCwd"] == "/repo");
                    Ok(Some(json!(true)))
                })
            },
        );
    }

    pub(in crate::sessions) fn worker_delete(profile: &std::path::Path, payload: Value) -> Handled {
        install_test_pool();
        let mut ctx = ctx();
        ctx.user_data = Some(profile.into());
        ipc_sessions_delete(ctx, vec![payload])
    }

    #[tokio::test]
    async fn delete_keeps_the_running_refusal_in_the_page_exception() {
        let _guard = crate::TEST_LOCK.lock().await;
        install_test_pool();
        for device in [Value::Null, json!("peer")] {
            let refusal = ipc_sessions_delete(
                ctx(),
                vec![json!({"sessionPath":"/s/busy.jsonl","device":device})],
            )
            .await
            .unwrap_err();
            assert_eq!(refusal.code, "session_running");
            assert!(refusal.message.starts_with("[session_running] "));
        }
    }

    #[tokio::test]
    async fn peer_rename_invalidates_the_right_host_and_windows_use_the_pool() {
        let _guard = crate::TEST_LOCK.lock().await;
        let (events, _tx, mut frames) = Events::capture();
        *INDEX.relock() = Some(Binding {
            events: Some(events),
            ..Binding::default()
        });
        assert!(!hosted_holds(ctx(), "tab:a").await.unwrap());
        install_test_pool();
        let rename = ipc_sessions_rename(
            ctx(),
            vec![json!({"device":"peer","sessionPath":"/s/a.jsonl","name":" Name "})],
        );
        assert_eq!(rename.await.unwrap(), None);
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["event"], "sessions.hostStale");
        assert_eq!(parsed["data"]["device"], "peer");
        let moved = ipc_sessions_move(
            ctx(),
            vec![json!({"sessionPath": "/s/a.jsonl", "cwd": "/repo"})],
        );
        assert_eq!(moved.await.unwrap_err().code, "session_open_in_tab");
        let moved = ipc_sessions_move(
            ctx(),
            vec![json!({"sessionPath": "native-1", "cwd": "/repo"})],
        );
        assert_eq!(moved.await.unwrap_err().code, "native_session_unsupported");

        assert_eq!(
            ipc_board_open_window(ctx(), vec![]).await.unwrap(),
            Some(json!(true))
        );
        assert_eq!(
            ipc_session_open_new_window(ctx(), vec![json!({"sessionPath":"/s/b.jsonl"})])
                .await
                .unwrap(),
            Some(json!(true))
        );
        assert_eq!(
            ipc_sessions_rename(ctx(), vec![json!({"sessionPath":"a.jsonl","name":"  "})])
                .await
                .unwrap_err()
                .code,
            "session_name_empty"
        );
        *INDEX.relock() = None;
    }
}
