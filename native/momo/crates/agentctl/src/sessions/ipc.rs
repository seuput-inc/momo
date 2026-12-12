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
use crate::ipc::port::IpcPort;
use crate::ipc::{Handled, IpcContext};
use crate::server::{Fault, Registry, Reply, Scope};

static PORT: IpcPort = IpcPort::new(
    "sessions_unavailable",
    "Sessions IPC service is not connected",
);

/// Inputs supplied by the desktop index, never by a page.
#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Binding {
    sessions_root: Option<PathBuf>,
    index: Option<String>,
    default_cwd: Option<String>,
    process_cwd: Option<String>,
    bots: Option<Value>,
    control_port: Option<u64>,
}
static INDEX: Mutex<Option<Binding>> = Mutex::new(None);

/// Only the main pool, never a window or index supplied by a page.
type Cwd = fn(IpcContext, Option<String>) -> Handled;
type Owner = fn(String, Option<String>) -> Handled;
type RenamePeer = fn(String, String, String) -> Handled;
static POOL: OnceLock<(Cwd, Owner, RenamePeer)> = OnceLock::new();

pub fn install_pool(cwd: Cwd, owner: Owner, rename_peer: RenamePeer) {
    let _ = POOL.set((cwd, owner, rename_peer));
}

fn binding() -> Binding {
    INDEX.relock().clone().unwrap_or_default()
}

pub(crate) fn owner_changed() {
    if let Some(index) = binding().index
        && let Ok(port) = PORT.connected()
    {
        port.connection()
            .send("sessions.nativeChanged", &json!({"index":index}));
    }
}

/// The numbered stock index is shared with sidebar refreshes in main. Only its
/// folder projection is needed for project membership and search, never a title or prompt.
pub async fn session_folders(ctx: IpcContext) -> Result<Vec<SessionFolder>, Fault> {
    let rows = PORT.ask("listKnown", ctx, vec![json!("folders")]).await?;
    let mut folders: Vec<SessionFolder> = serde_json::from_value(rows).map_err(Fault::internal)?;
    super::deleted::retain_visible(&mut folders, |row| Some(&row.session_path));
    Ok(folders)
}

async fn local_cwd(ctx: IpcContext, payload: &Value) -> Result<Option<String>, Fault> {
    if payload["scope"] != "local" {
        return Ok(None);
    }
    if let Some((read, _, _)) = POOL.get()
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
    let (_, owner, _) = POOL
        .get()
        .ok_or_else(|| Fault::new("sessions_unavailable", "No session pool"))?;
    Ok(owner(path.to_owned(), device.map(str::to_owned))
        .await?
        .filter(|row| !row.is_null()))
}

async fn peer_scope(ctx: IpcContext, device: &str, scope: &str) -> Result<Value, Fault> {
    let mut params = json!({"scope":scope});
    if scope == "local"
        && let Some((read, _, _)) = POOL.get()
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
    registry.add("sessions.ipcPort", |call| {
        Box::pin(async move {
            let binding: Binding = call.params()?;
            let reply = PORT.open_call(call).await?;
            *INDEX.relock() = Some(binding);
            Ok(reply)
        })
    });
}

pub fn ipc_board_open_window(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("openBoardWindow", ctx, args)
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
            Some((read, _, _)) => read(ctx.clone(), device.map(str::to_owned)).await?,
            None => None,
        };
        target.insert("callerCwd".into(), caller_cwd.unwrap_or_default());
        PORT.ask_value("openNewWindow", ctx, vec![Value::Object(target)])
            .await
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

pub fn ipc_sessions_delete(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let path = session_path(&args)?;
        let payload = &args[0];
        let mut target = Map::new();
        for key in ["backend", "resumeHandle"] {
            if let Some(value) = payload.get(key) {
                target.insert(key.to_owned(), value.clone());
            }
        }
        // LocalHostServices still shares its in-flight delete lock, holder
        // verification and exit barrier with control requests and peer tabs.
        let mut request = vec![json!(path), json!(device(payload))];
        if !target.is_empty() {
            request.push(Value::Object(target));
        }
        PORT.ask_void("delete", ctx, request).await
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
        PORT.ask_value("handOff", ctx, vec![json!(path), json!(host)])
            .await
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
        if !read && let Ok(port) = PORT.connected() {
            port.connection().send("sessions.linksChanged", &());
        }
        Ok(Some(reply))
    })
}

/// Stock rows and their live folder facts, before owner history is folded in. Null means the
/// index could not be read, so callers must retain the last known registrations.
pub(crate) fn list_known(ctx: IpcContext) -> Handled {
    PORT.ask_value("listKnown", ctx, Vec::new())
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
        let mut list = PORT.ask("list", ctx.clone(), vec![json!(device)]).await?;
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
        // Only the hosted-tab registry owns transient live aliases. It supplies
        // a path, never transcript contents and never the trusted storage root.
        let live;
        let path = if path.starts_with("momo-live:") {
            live = PORT
                .ask("catalogLane", ctx.clone(), vec![json!(path)])
                .await?;
            live.as_str()
                .ok_or_else(|| Fault::new("session_not_open", "This session has ended."))?
        } else {
            path
        };
        require_file(path)?;
        let index = binding();
        if path.starts_with("momo-journal:") {
            let (Some(profile), Some(bots)) = (&ctx.user_data, index.bots) else {
                return Err(Fault::new(
                    "sessions_unavailable",
                    "Native session journal root unavailable",
                ));
            };
            let input =
                serde_json::from_value(json!({"profile":profile,"bots":bots,"sessionRef":path}))
                    .map_err(Fault::invalid_params)?;
            let messages = super::blocking(move || super::catalog::history(input)).await?;
            return Ok(Some(Value::Array(messages)));
        }
        let path = index.stock_path(path)?;
        let messages = stock(&index, "sessions.messages", &path, None).await?;
        Ok(Some(if messages.is_array() {
            messages
        } else {
            json!([])
        }))
    })
}

/// Both stock operations run paths() in stock-helper/sessions.ts. It checks
/// canonical containment, symlink leaves and dangling ancestors before opening.
async fn stock(
    index: &Binding,
    method: &str,
    path: &str,
    cwd: Option<&str>,
) -> Result<Value, Fault> {
    let (Some(root), Some((host, events))) = (&index.sessions_root, crate::stock::desktop()) else {
        return Err(Fault::new(
            "sessions_unavailable",
            "Stock session storage is not connected",
        ));
    };
    let mut params = json!({"sessionsRoot":root,"sessionPath":path});
    if let Some(cwd) = cwd {
        params["cwd"] = json!(cwd);
    }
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
        let port = PORT.connected()?;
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
            port.connection()
                .send("sessions.hostStale", &json!({"device":device}));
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
        port.connection().send(
            "sessions.changed",
            &super::Changed {
                index: &name,
                names: None,
            },
        );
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
        let Some(device) = device(payload) else {
            return PORT
                .ask_void("rename", ctx, vec![json!(path), payload["name"].clone()])
                .await;
        };
        require_file(path)?;
        let name = js::trim(payload["name"].as_str().unwrap_or_default());
        if name.is_empty() {
            return Err(Fault::new(
                "session_name_empty",
                "Session name cannot be empty",
            ));
        }
        let port = PORT.connected()?;
        let (_, _, rename) = POOL
            .get()
            .ok_or_else(|| Fault::new("sessions_unavailable", "No session pool"))?;
        rename(path.to_owned(), device.to_owned(), name.to_owned()).await?;
        port.connection()
            .send("sessions.hostStale", &json!({"device":device}));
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
            let paths = session_folders(ctx)
                .await?
                .into_iter()
                .filter(|row| {
                    cwd.as_ref()
                        .is_none_or(|cwd| index.resolve(&row.cwd) == *cwd)
                })
                .map(|row| row.session_path)
                .collect();
            let name = index
                .index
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
            return serde_json::from_str(&momo_base::json::whole_surrogates(&text))
                .map(Some)
                .map_err(Fault::internal);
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
        PORT.ask_void("stop", ctx, args).await
    })
}

pub fn ipc_sessions_summaries(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("summaries", ctx, args)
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
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::*;
    use crate::ipc::Caller;
    use crate::ports::{Port, apply_answer};
    use crate::server::Events;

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

    #[tokio::test]
    async fn uses_live_index_and_owner_facts_but_forwards_only_hosted_mutations_and_windows() {
        let _guard = crate::TEST_LOCK.lock().await;
        PORT.replace(None);

        assert_eq!(
            ipc_sessions_list(ctx(), vec![]).await.err().unwrap().code,
            "sessions_unavailable"
        );

        let (events, _tx, mut frames) = Events::capture();
        let port = Port::open(&events, 93_107, Value::Null).unwrap();
        PORT.replace(Some(Arc::clone(&port)));

        assert!(!hosted_holds(ctx(), "tab:a").await.unwrap());
        for (path, expected) in [("/peer", true), ("/owner", false), ("/missing", false)] {
            let held = tokio::spawn(hosted_holds(ctx(), path));
            let frame = frames.recv().await.unwrap();
            let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
            assert_eq!(parsed["data"]["method"], "summaries");
            let summary = json!({"sessions":[{"sessionPath":"/peer","openFor":"device","status":"ready"},
                                            {"sessionPath":"/owner","status":"ready"}]});
            apply_answer(
                &port,
                parsed["data"]["ask"].as_u64().unwrap(),
                Ok(&summary.to_string()),
            );
            assert_eq!(held.await.unwrap().unwrap(), expected);
        }

        let list = tokio::spawn(ipc_sessions_list(ctx(), vec![json!({"scope": "global"})]));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "list");
        assert_eq!(parsed["data"]["args"]["caller"]["window"], 3);
        let versioned = json!({"version":"v1","sessions":[{"path":"s.jsonl","cwd":"/x"}]});
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(&versioned.to_string()),
        );
        assert_eq!(
            list.await.unwrap().unwrap(),
            Some(versioned["sessions"].clone())
        );

        let list = tokio::spawn(ipc_sessions_list(
            ctx(),
            vec![json!({"versioned":true,"scope":"local"})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(&versioned.to_string()),
        );
        assert_eq!(list.await.unwrap().unwrap(), Some(versioned));

        for (method, call) in [
            (
                "stop",
                tokio::spawn(ipc_sessions_stop(
                    ctx(),
                    vec![json!({"sessionPath": "/s/a.jsonl"})],
                )),
            ),
            (
                "delete",
                tokio::spawn(ipc_sessions_delete(
                    ctx(),
                    vec![json!({"sessionPath": "/s/a.jsonl"})],
                )),
            ),
            (
                "rename",
                tokio::spawn(ipc_sessions_rename(
                    ctx(),
                    vec![json!({"sessionPath": "/s/a.jsonl", "name": "New"})],
                )),
            ),
        ] {
            let frame = frames.recv().await.unwrap();
            let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
            assert_eq!(parsed["data"]["method"], method);
            apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("null"));
            assert_eq!(call.await.unwrap().unwrap(), None);
        }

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
        );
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

        let alias = tokio::spawn(ipc_sessions_messages(
            ctx(),
            vec![json!({"sessionPath":"momo-live:1"})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "catalogLane");
        assert_eq!(parsed["data"]["args"]["args"], json!(["momo-live:1"]));
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#""momo-wsl:bad""#),
        );
        assert_eq!(
            alias.await.unwrap().unwrap_err().code,
            "wsl_session_unavailable"
        );

        let board = tokio::spawn(ipc_board_open_window(ctx(), vec![]));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "openBoardWindow");
        apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("true"));
        assert_eq!(board.await.unwrap().unwrap(), Some(json!(true)));

        let new_win = tokio::spawn(ipc_session_open_new_window(
            ctx(),
            vec![json!({"sessionPath": "/s/b.jsonl"})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "openNewWindow");
        apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("true"));
        assert_eq!(new_win.await.unwrap().unwrap(), Some(json!(true)));

        // Search may narrow the current stock list, never expand it, even
        // if a candidate from a previous read or a page-provided path is present.
        let dir = tempfile::tempdir().unwrap();
        let index = "ipc-search";
        let files = ["first", "second", "third"].map(|id| dir.path().join(format!("{id}.jsonl")));
        for file in &files {
            std::fs::write(file, "hello").unwrap();
        }
        super::super::listed(
            serde_json::from_value(json!({
                "index":index, "root":dir.path(),
                "rows":[{"id":"1","path":files[0]},{"id":"2","path":files[1]}]
            }))
            .unwrap(),
        )
        .unwrap();
        *INDEX.relock() = Some(Binding {
            index: Some(index.into()),
            process_cwd: Some(dir.path().to_string_lossy().into_owned()),
            ..Binding::default()
        });
        let search = tokio::spawn(ipc_sessions_search(
            ctx(),
            vec![json!({"scope": "local", "query": "hello","paths":files,"cwd":"/other"})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "listKnown");
        assert_eq!(parsed["data"]["args"]["args"], json!(["folders"]));
        let rows = json!([
            {"cwd":"/repo/.","sessionPath":files[0]},
            {"cwd":"/other","sessionPath":files[1]},
            {"cwd":"/repo","sessionPath":files[2]}
        ]);
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(&rows.to_string()),
        );
        assert_eq!(
            search.await.unwrap().unwrap(),
            Some(json!([{"path":files[0]}]))
        );
        super::super::INDEXES.relock().remove(index);
        *INDEX.relock() = None;

        PORT.replace(None);
    }
}
