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
    Completion, Edition, Identity, Publication, Revision, catalog_row, hosted_lanes,
    hosted_opening, install_publications, label_lane, opening_row, refresh_owner, summary_facts,
    worker_folders,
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
    // Before any tab opens: a landing the last run did not record is this computer's session.
    if let Err(error) = crate::remote::handoff::recover(profile) {
        eprintln!(
            "[session-handoff] not settled at the start: {}",
            error.message
        );
    }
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
    lifecycle::delete(ctx, path, &target, true).await?;
    Ok(())
}

/// Answers `{sessionPaths}`: every name the deleted conversation went by. The list names a closed native conversation
/// by its journal alone, so the page that asked cannot know the ids its tabs kept their rows under.
pub fn ipc_sessions_delete(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let path = session_path(&args)?;
        let names = lifecycle::delete(ctx, path, &args[0], false)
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
        Ok(Some(json!({"sessionPaths":names})))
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
        let mut list = listing::list(ctx.clone(), device).await?.into_value();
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
    stored_transcript(ctx, args, false)
}

/// The newest rows of `sessions:messages`, for a tab whose agent does not answer yet: `{sessionPaths, messages}`, the
/// names being those of the conversation read, which a continued reference leads to (`ipc::tabs::opening` resolves it
/// alike), so the page can tell the rows are its tab's.
pub fn ipc_sessions_tail(ctx: IpcContext, args: Vec<Value>) -> Handled {
    stored_transcript(ctx, args, true)
}

fn stored_transcript(ctx: IpcContext, args: Vec<Value>, tail: bool) -> Handled {
    Box::pin(async move {
        let payload = args.first().unwrap_or(&Value::Null);
        let path = payload["sessionPath"]
            .as_str()
            .ok_or_else(|| Fault::new("port_error", "A session path is required."))?;
        if let Some(device) = device(payload) {
            let mut params = serde_json::json!({"sessionPath": path});
            if let Some(bot) = payload["botId"].as_str().filter(|_| tail) {
                params["botId"] = json!(bot);
            }
            let method = if tail {
                "sessions.tail"
            } else {
                "sessions.messages"
            };
            return Ok(Some(
                crate::remote::devices::host_call::request(device, method, params, None).await?,
            ));
        }
        let read = if tail {
            Read::Tail(payload["botId"].as_str())
        } else {
            Read::Whole
        };
        messages(ctx, path, vec![], read).await.map(Some)
    })
}

enum Read<'a> {
    Whole,
    /// The newest rows for a pick, of the named bot's chat when a bot's is picked.
    Tail(Option<&'a str>),
}

async fn messages(
    ctx: IpcContext,
    path: &str,
    hidden: Vec<String>,
    read: Read<'_>,
) -> Result<Value, Fault> {
    let (tail, bot) = match read {
        Read::Whole => (false, None),
        Read::Tail(bot) => (true, bot),
    };
    // Only the hosted-tab registry owns transient live aliases. It supplies
    // a path, never transcript contents and never the trusted storage root.
    let owned;
    let asked = path;
    let path = if tail && (path.starts_with("momo-live:") || path.starts_with("momo-journal:")) {
        owned = listing::opening_row(ctx.clone(), path).await?["path"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        &owned
    } else if path.starts_with("momo-live:") {
        owned = listing::catalog_lane(ctx.clone(), path).await?;
        &owned
    } else {
        path
    };
    refuse_hidden(&hidden, path, asked)?;
    require_file(path)?;
    let index = binding();
    // A tab the last run left names a native conversation by its id alone.
    if path.starts_with("momo-journal:")
        || (tail && crate::schedules::rules::native_session_id(path))
    {
        let (Some(profile), Some(bots)) = (&ctx.user_data, index.bots) else {
            return Err(Fault::new(
                "sessions_unavailable",
                "Native session journal root unavailable",
            ));
        };
        let input = serde_json::from_value(
            json!({"profile":profile,"bots":bots,"sessionRef":path, "hidden":hidden, "bot":bot}),
        )
        .map_err(Fault::invalid_params)?;
        return super::blocking(move || {
            if tail {
                super::catalog::tail(input)
                    .map(|(names, rows)| json!({"sessionPaths":names,"messages":rows}))
            } else {
                super::catalog::history(input).map(Value::Array)
            }
        })
        .await;
    }
    // A restored worker must prove from the same journal that nobody
    // took it over before retirement can delete it.
    let file = path;
    let path = opening::local_file(path, cfg!(windows))
        .ok_or_else(|| Fault::new("invalid_session_path", "Invalid session path"))?;
    let answer = |rows: Vec<Value>| {
        if tail {
            json!({"sessionPaths":[file],"messages":super::tail::newest(rows)})
        } else {
            Value::Array(rows)
        }
    };
    let Some(index) = lifecycle::stock_index(index, ctx.user_data.as_deref(), &path)? else {
        return Ok(answer(vec![]));
    };
    if tail && let Some(root) = index.sessions_root.clone() {
        let journal = PathBuf::from(&path);
        if let Some(rows) =
            super::blocking(move || Ok(super::stored::tail(&root, &journal))).await?
        {
            return Ok(json!({"sessionPaths":[file],"messages":rows}));
        }
    }
    let method = if tail {
        "sessions.tail"
    } else {
        "sessions.messages"
    };
    Ok(match stock(&index, method, &path, None).await? {
        Value::Array(rows) => answer(rows),
        _ => answer(vec![]),
    })
}

/// A session the person hid from agents, by the file `path` or the reference `asked` it was reached by.
fn refuse_hidden(hidden: &[String], path: &str, asked: &str) -> Result<(), Fault> {
    if hidden
        .iter()
        .any(|hidden| hidden == path || hidden == asked)
        || (!hidden.is_empty() && opening::stock_file(path) && hidden_stock(hidden, path))
    {
        return Err(Fault::new(
            "session_hidden",
            "The user hid that session from agents.",
        ));
    }
    Ok(())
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
    let (row, messages) = isolated_worker_row(path).await?;
    Some((row, messages.await?))
}

/// A closed worker may have no checkout to retire. Defer the separate stock
/// transcript request until the caller has inspected its folder.
pub(crate) async fn isolated_worker_row(
    path: &str,
) -> Option<(
    crate::agentctl::service::types::StoredSession,
    impl Future<Output = Option<Vec<crate::agentctl::service::types::AgentMessage>>>,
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
    let file = path.clone();
    Some((
        crate::agentctl::service::types::StoredSession {
            id: id.into(),
            path,
            cwd,
            title: row["title"].as_str().unwrap_or_default().into(),
            ..Default::default()
        },
        async move {
            let messages = stock(&index, "sessions.messages", &file, None).await.ok()?;
            serde_json::from_value(messages).ok()
        },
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

/// How long this computer's session `path` took and on what (`Pace`); null for one whose conversation is no omp journal.
pub async fn session_pace(path: &str) -> Result<Value, Fault> {
    if !opening::stock_file(path) {
        return Ok(Value::Null);
    }
    super::pace::of(std::path::Path::new(path)).await
}

/// Held until the file is at its new path: a tombstone names one path, so a session that moved while another
/// computer may own it would run on both.
fn claim_move(path: &str) -> Result<super::deleted::Mutation, Fault> {
    let claim = super::deleted::Mutation::begin(path, None)?;
    if super::deleted::has(path, None) {
        return Err(Fault::new(
            "session_deleted",
            "The session was deleted or handed to another computer",
        ));
    }
    Ok(claim)
}

fn open_in_tab() -> Fault {
    Fault::new("session_open_in_tab", "Session is open in a tab")
}

async fn plan_move(index: &Binding, source: &str, target: &str) -> Result<String, Fault> {
    stock(index, "sessions.planMove", source, Some(target))
        .await?
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| Fault::new("port_error", "Expected a session path"))
}

/// A session hidden from agents (`sidebar.agentHidden`) that goes from `from` to `to` is hidden at both until it has
/// arrived. Whether that added `to`.
async fn hide_arriving(ctx: &IpcContext, from: &str, to: &str) -> Result<bool, Fault> {
    let (from, to) = (from.to_owned(), to.to_owned());
    crate::prefs::ipc::sidebar_hidden(ctx, move |hidden| {
        if hidden_stock(hidden, &from) && !hidden_stock(hidden, &to) {
            hidden.push(to);
        }
    })
    .await
}

/// The session arrived at `to` (`planned` unless stock answered another path): what hid it at `from` hides it there,
/// and no longer hides `from` unless `keep_from`.
async fn hide_moved(
    ctx: &IpcContext,
    from: &str,
    planned: &str,
    to: &str,
    keep_from: bool,
) -> Result<(), Fault> {
    let [from, planned, to] = [from, planned, to].map(str::to_owned);
    crate::prefs::ipc::sidebar_hidden(ctx, move |hidden| {
        if !hidden_stock(hidden, &from) && !hidden_stock(hidden, &planned) {
            return;
        }
        if !hidden_stock(hidden, &to) {
            hidden.push(to.clone());
        }
        hidden.retain(|path| {
            let left = |old: &str| hidden_stock(std::slice::from_ref(path), old);
            hidden_stock(std::slice::from_ref(path), &to)
                || (keep_from && left(&from))
                || !(left(&from) || left(&planned))
        });
    })
    .await
    .map(drop)
}

/// This computer's file `path` moved to the project folder `cwd`; its path now.
async fn move_file(
    ctx: &IpcContext,
    path: &str,
    cwd: &str,
    mut claim: super::deleted::Mutation,
) -> Result<String, Fault> {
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
    lifecycle::settle_landed(ctx).await?;
    let planned = plan_move(&index, &source, &target).await?;
    claim.extend(&planned, None)?;
    // A removal that has the folder, or took it since the look above, keeps the session where it is.
    momo_base::disk::arriving(std::path::Path::new(&target)).await?;
    // The session may have left this path before, handed away or moved. The disk forgets that first: a tombstone
    // that came back after a restart would hide the session, or let a landing take its file for a leftover.
    super::deleted::forget(&planned)?;
    // Hidden there before the file is: no agent sees it under its new path in between.
    let hid = hide_arriving(ctx, &source, &planned).await?;
    let answer = stock(&index, "sessions.move", &source, Some(&target)).await;
    let moved = answer.and_then(|answer| {
        answer["sessionPath"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| Fault::new("port_error", "Expected a moved session path"))
    });
    let moved = match moved {
        Ok(moved) => moved,
        Err(fault) => {
            // The helper may have moved it and lost its answer: a file there stays hidden.
            if hid && !std::path::Path::new(&planned).exists() {
                let gone = planned.clone();
                let undone = crate::prefs::ipc::sidebar_hidden(ctx, move |hidden| {
                    hidden.retain(|path| *path != gone)
                });
                if let Err(error) = undone.await {
                    eprintln!("momo-core: a hidden session's entry stayed: {}", error.code);
                }
            }
            return Err(fault);
        }
    };
    let moved = moved.as_str();
    // Before its old path stops being hidden: the questions it asked are found under the new one by then. While they
    // still name the old path, that stays hidden too, or a paired computer would read them.
    let questions = index.control_port.map_or(Ok(()), |port| {
        crate::agentctl::service::instance(port)?
            .items()
            .move_questions(&source, moved)
            .map_err(Fault::io)
    });
    if let Err(error) = &questions {
        eprintln!(
            "momo-core: a moved session's ended questions keep its old path: {}",
            error.message
        );
    }
    if let Err(error) = hide_moved(ctx, &source, &planned, moved, questions.is_err()).await {
        // It is where it was hidden above; only the entry of its old path stayed.
        eprintln!(
            "momo-core: a moved session's hidden entry stayed: {}",
            error.code
        );
    }
    // The same path, unless stock changed how it names a project's folder.
    super::deleted::clear(moved);
    super::forget_text(super::ChangedPaths {
        index: name.clone(),
        paths: vec![source, moved.to_owned()],
    });
    emit("sessions.changed", json!({"index":name,"names":null}));
    Ok(moved.to_owned())
}

/// Where a bot chat's file goes once the bot's folder is at `cwd`. The folder is not there yet.
pub async fn plan_bot_session_move(path: &str, cwd: &str) -> Result<String, Fault> {
    movable(path)?;
    let index = binding();
    plan_move(&index, &index.stock_path(path)?, &index.resolve(cwd)).await
}

/// A bot's folder moved to `cwd` and its chat's file follows. The person's Move refuses a chat a tab holds; this one
/// does not look, since the folder's move stopped the omp of every chat there first (`bots.release`) and starts them
/// again on the moved files.
pub async fn move_bot_session(ctx: &IpcContext, path: &str, cwd: &str) -> Result<String, Fault> {
    movable(path)?;
    let claim = claim_move(path)?;
    move_file(ctx, path, cwd, claim).await
}

pub fn ipc_sessions_move(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let path = session_path(&args)?;
        let device = device(&args[0]);
        let cwd = args[0]["cwd"]
            .as_str()
            .filter(|cwd| device.is_some() || absolute(cwd))
            .ok_or_else(|| Fault::new("not_absolute_path", "Not an absolute path"))?;
        movable(path)?;
        let claim = match device {
            Some(_) => None,
            None => Some(claim_move(path)?),
        };
        if owner(path, device).await?.is_some() {
            return Err(open_in_tab());
        }
        let Some(claim) = claim else {
            let device = device.unwrap_or_default();
            let moved = crate::remote::devices::host_call::request(
                device,
                "sessions.move",
                json!({"sessionPath":path,"cwd":cwd}),
                None,
            )
            .await?;
            emit("sessions.hostStale", json!({"device":device}));
            return Ok(Some(moved));
        };
        move_file(&ctx, path, cwd, claim)
            .await
            .map(|moved| Some(json!(moved)))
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
            return search_local(ctx, query, index, cwd, payload["forAgents"] == true)
                .await
                .map(Some);
        };
        let scope = if payload["scope"] == "local" {
            "local"
        } else {
            "global"
        };
        let mut params = peer_scope(ctx, device, scope).await?;
        if payload["forAgents"] == true {
            params["forAgents"] = json!(true);
        }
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
    for_agents: bool,
) -> Result<Value, Fault> {
    let hidden_paths = || {
        if !for_agents {
            return Ok(vec![]);
        }
        let profile = ctx
            .user_data
            .as_ref()
            .ok_or_else(|| Fault::new("sessions_unavailable", "No owner profile"))?;
        peer::hidden_paths(&profile.join("prefs.json").to_string_lossy())
    };
    let hidden = hidden_paths()?;
    let native = for_agents && index.bots.is_some();
    let folders = match session_folders(ctx.clone()).await {
        Ok(folders) => folders,
        Err(_) if native => vec![],
        Err(error) => return Err(error),
    };
    let paths = folders
        .into_iter()
        .filter(|row| {
            !hidden_stock(&hidden, &row.session_path)
                && cwd
                    .as_ref()
                    .is_none_or(|cwd| index.resolve(&row.cwd) == *cwd)
        })
        .map(|row| row.session_path)
        .collect();
    let name = index
        .index
        .clone()
        .ok_or_else(|| Fault::new("sessions_unavailable", "No session index"))?;
    let hits = super::search_listed(
        super::SearchParams {
            index: name,
            paths,
            query: super::snippet::Query::Text(query.to_owned()),
        },
        Scope::detached(),
    )
    .await?;
    // The snippet may end between UTF-16 units. This IPC route carries
    // a Value, while the helper's own wire can carry raw JSON escapes.
    let text = serde_json::to_string(&hits).map_err(Fault::internal)?;
    let mut hits: Vec<Value> =
        serde_json::from_str(&momo_base::json::whole_surrogates(&text)).map_err(Fault::internal)?;
    if for_agents && let (Some(profile), Some(bots)) = (ctx.user_data.clone(), index.bots.clone()) {
        let query = query.to_owned();
        let scope = index.clone();
        let cwd = cwd.clone();
        hits.extend(
            super::blocking(move || {
                super::catalog::search_visible(profile, bots, hidden, &query, |folder| {
                    cwd.as_ref().is_none_or(|cwd| scope.resolve(folder) == *cwd)
                })
            })
            .await?,
        );
    }
    if for_agents {
        // Reopen each native hit through the same audience and alias checks:
        // a transfer, deletion or hidden provisional id may race a long scan.
        let latest = hidden_paths()?;
        let profile = ctx.user_data.clone();
        hits = super::blocking(move || {
            if let (Some(profile), Some(bots)) = (profile, index.bots.clone()) {
                super::catalog::retain_authorized(&profile, bots, &latest, &mut hits, |folder| {
                    cwd.as_ref().is_none_or(|cwd| index.resolve(folder) == *cwd)
                })?;
            }
            hits.retain(|hit| {
                hit["path"].as_str().is_some_and(|path| {
                    path.starts_with("momo-journal:") || !hidden_stock(&latest, path)
                })
            });
            Ok(hits)
        })
        .await?;
        hits.sort_by_key(|hit| {
            !super::search::resolution(hit["snippet"].as_str().unwrap_or_default())
        });
    }
    super::deleted::retain_visible(&mut hits, |row| row["path"].as_str());
    Ok(Value::Array(hits))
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
mod mutation_tests;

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
    async fn worker_checkout_reserves_saved_folders_without_a_stock_host() {
        use crate::agent::{BackendId, ProviderCliKind};
        let _guard = crate::TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().canonicalize().unwrap();
        let sessions = profile.join("sessions");
        let project = sessions.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let old = profile.join("removed");
        std::fs::write(
            project.join("saved.jsonl"),
            format!("{}\n", json!({"type":"session","id":"saved","cwd":old})),
        )
        .unwrap();
        std::fs::write(project.join("partial.jsonl"), "{").unwrap();
        #[cfg(unix)]
        {
            let other = profile.join("external.jsonl");
            std::fs::write(
                &other,
                r#"{"type":"session","id":"link","cwd":"elsewhere"}"#,
            )
            .unwrap();
            std::os::unix::fs::symlink(other, project.join("link.jsonl")).unwrap();
        }
        crate::sessions::catalog::saved_for_test(
            &profile,
            BackendId::ProviderCli(ProviderCliKind::Codex),
            "worker",
        );
        let previous = INDEX.relock().replace(Binding {
            index: Some("worker-test".into()),
            profile: Some(profile.clone()),
            sessions_root: Some(sessions),
            ..Default::default()
        });
        let result = worker_folders().await;
        *INDEX.relock() = previous;
        let folders = result.unwrap();
        assert_eq!(folders.len(), 2);
        assert!(folders.contains(&old.to_string_lossy().into_owned()));
        assert!(folders.contains(&profile.to_string_lossy().into_owned()));
    }

    #[tokio::test]
    async fn indexed_agent_search_rechecks_hidden_and_device_tombstones_on_the_owner() {
        use crate::agent::{BackendId, ProviderCliKind};
        use crate::sessions::{catalog, deleted};
        let _guard = crate::TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().canonicalize().unwrap();
        let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
        let name = "fixture-history-needle";
        let path = catalog::saved_for_test(&profile, backend, name);
        let mut owner = ctx();
        owner.user_data = Some(profile.clone());
        let previous = INDEX.relock().replace(Binding {
            index: Some("fts-owner-test".into()),
            profile: Some(profile.clone()),
            default_cwd: Some(profile.to_string_lossy().into_owned()),
            bots: Some(json!({"root":profile.join("bots"),"file":profile.join("bots.json")})),
            ..Default::default()
        });
        let before = deleted::use_file(Some(profile.join("deleted-sessions.json")));
        let args = json!({"scope":"global","forAgents":true,"query":"history-needle"});
        let search = || peer::request(owner.clone(), "sessions.search", args.clone());
        deleted::add_of(&path, Some("elsewhere"), None);
        let here = ipc_sessions_search(owner.clone(), vec![args.clone()]).await;
        let there = search().await;
        let prefs = profile.join("prefs.json");
        crate::prefs::set(
            prefs.to_str().unwrap(),
            "sidebar.agentHidden",
            json!([name]),
        )
        .unwrap();
        let hidden = search().await;
        crate::prefs::set(prefs.to_str().unwrap(), "sidebar.agentHidden", json!([])).unwrap();
        let revealed = search().await;
        deleted::add_of(&path, None, None);
        let removed = search().await;
        deleted::use_file(before);
        *INDEX.relock() = previous;
        crate::prefs::flush(Duration::from_secs(2));
        let hits = here.unwrap().unwrap();
        assert_eq!(hits[0]["path"], path, "{hits}");
        assert_eq!(hits[0]["read"]["before"], "1");
        assert_eq!(there.unwrap(), hits);
        assert_eq!(hidden.unwrap(), json!([]));
        assert_eq!(revealed.unwrap(), hits);
        assert_eq!(removed.unwrap(), json!([]));
    }

    #[tokio::test]
    async fn switched_bot_files_keep_independent_listing_search_visibility_and_deletion() {
        use crate::agentctl::journal::bots::Bots;
        use std::fs;
        let _guard = crate::TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().canonicalize().unwrap();
        let root = profile.join("sessions");
        let cwd = profile.join("custom");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&cwd).unwrap();
        let [a, b] = ["original", "replacement"].map(|id| {
            let file = root.join(format!("{id}.jsonl"));
            let header = json!({"type":"session","id":id,"cwd":cwd});
            let message = json!({"type":"message","message":{"role":"user","content":id}});
            fs::write(&file, format!("{header}\n{message}\n")).unwrap();
            file.display().to_string()
        });
        let file = profile.join("bots.json");
        // Start from a registry without switch records.
        fs::write(
            &file,
            json!([{"id":"ada","name":"Ada","folder":cwd,"home":a,"sessions":[a]}]).to_string(),
        )
        .unwrap();
        let mut bots = Bots::new(Some(file.clone()));
        bots.change_peer("ada", |bot| {
            bot.continue_session(&a, &b);
            bot.home = Some(b.clone());
        })
        .unwrap();
        let index = "switch-files";
        let config = Binding {
            profile: Some(profile.clone()),
            sessions_root: Some(root.clone()),
            index: Some(index.into()),
            bots: Some(json!({"root":profile.join("bots"),"file":file})),
            stock_request: Some(|method, params| {
                let path = PathBuf::from(params["sessionPath"].as_str().unwrap());
                if method == "sessions.delete" {
                    fs::remove_file(path).map_err(Fault::io)?;
                    return Ok(Value::Null);
                }
                assert!(matches!(method, "sessions.messages" | "sessions.tail"));
                Ok(json!([{"method":method,"content":path.file_stem().unwrap().to_str().unwrap()}]))
            }),
            ..Default::default()
        };
        let rows =
            json!([{"id":"original","path":a,"cwd":cwd},{"id":"replacement","path":b,"cwd":cwd}]);
        let reply = super::super::listed(
            serde_json::from_value(
                json!({"index":index,"bots":config.bots,"root":root,"rows":rows}),
            )
            .unwrap(),
        )
        .unwrap();
        let shown: Value = serde_json::from_str(reply.result.get()).unwrap();
        let search = |paths: Value| {
            super::super::search_listed(
                serde_json::from_value(json!({"index":index,"paths":paths,"query":"original"}))
                    .unwrap(),
                Scope::detached(),
            )
        };
        let hits = serde_json::to_value(search(json!([a, b])).await.unwrap()).unwrap();
        let restricted = search(json!([b])).await.unwrap();
        let mut owner = ctx();
        owner.user_data = Some(profile.clone());
        let previous = INDEX.relock().replace(config);
        let hidden = messages(owner.clone(), &a, vec![a.clone()], Read::Whole).await;
        let hidden_tail = messages(owner.clone(), &a, vec![a.clone()], Read::Tail(None)).await;
        let tail = messages(owner.clone(), &b, vec![], Read::Tail(None)).await;
        let visible = messages(owner, &b, vec![], Read::Whole).await;
        let removed = worker_delete(&profile, json!({"sessionPath":b})).await;
        *INDEX.relock() = previous;
        assert_eq!(shown["listed"].as_array().unwrap().len(), 2);
        assert_eq!(hits[0]["path"], a);
        assert!(restricted.is_empty());
        assert_eq!(hidden.unwrap_err().code, "session_hidden");
        assert_eq!(hidden_tail.unwrap_err().code, "session_hidden");
        let read = |method| json!([{"method":method,"content":"replacement"}]);
        assert_eq!(visible.unwrap(), read("sessions.messages"));
        assert_eq!(
            tail.unwrap(),
            json!({"sessionPaths":[b],"messages":read("sessions.tail")})
        );
        removed.unwrap();
        assert!(PathBuf::from(a).exists());
        assert!(!PathBuf::from(b).exists());
    }

    /// The stock helper takes most of a second to start and shares one event loop with a scan of every session.
    #[tokio::test]
    async fn a_saved_omp_session_opens_without_the_stock_helper() {
        let _guard = crate::TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().canonicalize().unwrap();
        let root = profile.join("sessions");
        std::fs::create_dir_all(root.join("project")).unwrap();
        let file = root.join("project/chat.jsonl");
        let header = json!({"type":"session","version":3,"id":"chat","cwd":profile});
        let row = json!({"type":"message","id":"a","parentId":null,"timestamp":"2026-01-02T03:04:05.678Z",
            "message":{"role":"user","content":"saved"}});
        std::fs::write(&file, format!("{header}\n{row}\n")).unwrap();
        let file = file.display().to_string();
        let previous = INDEX.relock().replace(Binding {
            profile: Some(profile.clone()),
            sessions_root: Some(root),
            stock_request: Some(|method, _| panic!("asked stock for {method}")),
            ..Default::default()
        });
        let mut owner = ctx();
        owner.user_data = Some(profile.clone());
        let rows = messages(owner.clone(), &file, vec![], Read::Tail(None)).await;
        let folder = stored_folder(&owner, &file).await;
        *INDEX.relock() = previous;
        assert_eq!(
            rows.unwrap(),
            json!({"sessionPaths":[file],"messages":[{"role":"user","content":"saved"}]})
        );
        let folder = folder.unwrap();
        // As every folder is compared: on Windows without `canonicalize`'s `\\?\`, which this profile has.
        assert_eq!(
            folder["folder"],
            json!(momo_base::fs::disk::spelled(&profile))
        );
        assert_eq!(
            (&folder["id"], &folder["missing"]),
            (&json!("chat"), &json!(false))
        );
    }

    /// A model switch goes on in a new journal while the sidebar keeps the first one's reference: the stored rows are
    /// those of the conversation the open reaches, and say so.
    #[tokio::test]
    async fn a_continued_reference_reads_the_tail_of_the_conversation_its_open_reaches() {
        use crate::agent::{BackendId, ProviderCliKind};
        let _guard = crate::TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().canonicalize().unwrap();
        let bots = json!({"root":profile.join("bots"),"file":profile.join("bots.json")});
        let [before, after] = [
            (ProviderCliKind::Codex, "before"),
            (ProviderCliKind::ClaudeCode, "after"),
        ]
        .map(|(kind, native)| {
            super::super::catalog::saved_for_test(&profile, BackendId::ProviderCli(kind), native)
        });
        // The lane that switched closed: only the references the list kept know where the first one leads.
        let lane = json!({"ownerRef":"momo-live:one","tabId":"tab","cwd":profile,"kind":"agent",
            "backend":BackendId::ProviderCli(ProviderCliKind::ClaudeCode),"sessionPath":"after","stamp":0,
            "status":"ready","continuedFrom":[before]});
        for lanes in [json!([]), json!([lane]), json!([])] {
            super::super::catalog::list(
                serde_json::from_value(json!({"profile":profile,"bots":bots,"device":"local",
                    "stock":[],"lanes":lanes}))
                .unwrap(),
            )
            .unwrap();
        }
        let previous = INDEX.relock().replace(Binding {
            profile: Some(profile.clone()),
            index: Some("continued-tail".into()),
            bots: Some(bots),
            ..Default::default()
        });
        install_test_pool();
        let mut owner = ctx();
        owner.user_data = Some(profile.clone());
        let reached = opening_row(owner.clone(), &before).await;
        let read = messages(owner.clone(), &before, vec![], Read::Tail(None)).await;
        let hidden = messages(owner, &before, vec![after.clone()], Read::Tail(None)).await;
        *INDEX.relock() = previous;
        assert_eq!(reached.unwrap()["path"], after);
        let read = read.unwrap();
        assert_eq!(read["sessionPaths"], json!([after, "after"]));
        assert_eq!(read["messages"][0]["content"][0]["text"], "after");
        assert_eq!(hidden.unwrap_err().code, "session_hidden");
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
                assert_eq!(method, "sessions.row");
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
        assert!(!crate::sessions::deleted::asked(file.to_str().unwrap()));
        let folder = probe("sessions.folder", &file).await;
        // `formal/worker-reopen` F4: the folder is there, and the device's tab.open is still on its way.
        let asked = crate::sessions::deleted::asked(file.to_str().unwrap());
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
        assert!(asked, "no retirement takes it between the two requests");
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
