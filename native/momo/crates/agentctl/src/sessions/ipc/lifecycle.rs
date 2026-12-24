//! The desktop session mutations. An exclusive claim keeps a tab from reopening
//! between owner verification and the durable deletion or handoff record.
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::Arc;

use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::{FutureExt, future::try_join_all};
use tokio::io::AsyncReadExt;
use tokio::sync::Notify;

use super::*;
use crate::agent::BackendId;
use crate::agentctl::service::host::canonical_local_path_key;
use crate::remote::devices::host_call::request;
use crate::sessions::{self, catalog, deleted};
use catalog::DeleteOwner;
use deleted::{HandoffRequest, Mutation, Settlement};

fn invalid() -> Fault {
    Fault::new("invalid_session_path", "Invalid session path")
}

fn running() -> Fault {
    Fault::new("session_running", "Session is currently running")
}

fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn log(source: &str, message: &str, path: &str, device: Option<&str>, reason: Option<&str>) {
    let mut details = json!({"device":device.unwrap_or("local"),"session":file_name(path)});
    if let Some(reason) = reason {
        details["reason"] = json!(reason);
    }
    emit(
        "sessions.mutationLog",
        json!({"source":source,"message":message,"details":details}),
    );
}

fn changed(paths: Vec<String>) {
    if let Some(index) = binding().index {
        sessions::forget_text(sessions::ChangedPaths {
            index: index.clone(),
            paths,
        });
        emit("sessions.changed", json!({"index":index,"names":null}));
    }
}

fn notify_deleted(path: &str, device: Option<&str>, backend: Option<BackendId>) {
    emit(
        "sessions.deleted",
        json!({"sessionPath":path,"device":device,"backend":backend}),
    );
    if let Some(device) = device {
        emit("sessions.hostStale", json!({"device":device}));
    }
}

pub(super) fn hosted(path: &str) -> Vec<Value> {
    let key = path
        .ends_with(".jsonl")
        .then(|| canonical_local_path_key(path));
    listing::hosted_lanes()
        .into_iter()
        .filter(|row| {
            row["sessionPath"].as_str().is_some_and(|file| {
                file == path
                    || key.as_ref().is_some_and(|key| {
                        file.ends_with(".jsonl") && &canonical_local_path_key(file) == key
                    })
            })
        })
        .collect()
}

fn resolve_owner<'a>(
    path: &str,
    requested: &Value,
    holders: impl Iterator<Item = &'a Value>,
) -> Result<DeleteOwner, Fault> {
    let mut owner = if requested.get("backend").is_some() || requested.get("resumeHandle").is_some()
    {
        Some(DeleteOwner::verified(path, requested).ok_or_else(invalid)?)
    } else {
        None
    };
    for holder in holders {
        let live = DeleteOwner::verified(path, holder).ok_or_else(invalid)?;
        if owner
            .as_ref()
            .is_some_and(|current| current.backend != live.backend)
        {
            return Err(invalid());
        }
        owner = Some(live);
    }
    owner.ok_or_else(invalid)
}

/// Until the deletion notice, a hosted tab that already exited still needs
/// a normal close on failure. A failed delete never notifies the peer of deletion.
#[derive(Default)]
struct ClosedPeers(Vec<Value>);

impl Drop for ClosedPeers {
    fn drop(&mut self) {
        for tab in self.0.drain(..) {
            emit("sessions.hostedClosed", json!({"tabId":tab}));
        }
    }
}

/// What a local deletion of a native conversation id removes.
enum Native {
    /// The journal this verified owner names (and the one its provisional id was promoted to).
    Journal(DeleteOwner),
    /// A bot's chat whose first turn never wrote a journal: nothing on disk, only its record.
    Unwritten,
}

/// A bot's chat that no tab holds reaches deletion with no backend, so only this
/// host's bot registry and journals may name its owner (`catalog::bot_chat_owner`).
async fn bot_chat_owner(ctx: &IpcContext, path: &str) -> Result<Native, Fault> {
    let profile = ctx.user_data.clone().ok_or_else(invalid)?;
    let bots = binding().bots.ok_or_else(invalid)?;
    let id = path.to_owned();
    let owner = sessions::blocking(move || catalog::bot_chat_owner(&profile, bots, &id)).await?;
    Ok(owner.map_or(Native::Unwritten, Native::Journal))
}

/// Check every holder before closing any of them. Stock and native deletion
/// both wait for the actual exit of every process, including detached tabs.
async fn close(
    ctx: IpcContext,
    path: &str,
    device: Option<&str>,
    payload: &Value,
) -> Result<(Option<Native>, ClosedPeers), Fault> {
    let window = pool_action(
        ctx.clone(),
        json!({"action":"inspect","sessionPath":path,"device":device}),
    )
    .await?;
    let peers = if device.is_none() {
        if listing::hosted_opening(path) {
            return Err(running());
        }
        hosted(path)
    } else {
        Vec::new()
    };
    // AgentControl can discard a stored session only while it stays closed.
    // The close below also compares this observation with the live pool entry.
    if payload["onlyIfClosed"] == true && (!window.is_null() || !peers.is_empty()) {
        return Err(running());
    }
    let target = if device.is_none() && crate::schedules::rules::native_session_id(path) {
        let held = !peers.is_empty() || window.is_object();
        let named = payload.get("backend").is_some() || payload.get("resumeHandle").is_some();
        Some(if held || named {
            Native::Journal(resolve_owner(
                path,
                payload,
                peers.iter().chain(window.as_object().map(|_| &window)),
            )?)
        } else {
            bot_chat_owner(&ctx, path).await?
        })
    } else {
        None
    };
    if window["busy"] == true || peers.iter().any(|p| p["busy"] == true) {
        return Err(running());
    }
    let mut lanes = Vec::new();
    for peer in &peers {
        let id = peer["lane"].as_str().ok_or_else(running)?;
        if let Some(lane) = crate::sidecar::local_lane(id) {
            if crate::sidecar::is_lane_busy(id).await {
                return Err(running());
            }
            lanes.push((id, lane, peer["tabId"].clone()));
        } else if peer["processAlive"] == true {
            return Err(running());
        }
    }
    let mut closed = ClosedPeers::default();
    for (id, lane, tab) in lanes {
        if !lane.shutdown_confirmed(id).await {
            return Err(running());
        }
        closed.0.push(tab);
    }
    pool_action(
        ctx,
        json!({"action":"close","sessionPath":path,"device":device,"expected":window}),
    )
    .await?;
    if device.is_none() {
        listing::wait_hosted_exit(path).await?;
    }
    Ok((target, closed))
}

async fn stop_peer(peer: Value) -> Result<(), Fault> {
    let id = peer["lane"].as_str().ok_or_else(running)?;
    let Some(lane) = crate::sidecar::local_lane(id) else {
        return Err(running());
    };
    let mut events = crate::sidecar::subscribe(id);
    emit("sessions.hostedStopped", json!({"tabId":peer["tabId"]}));
    tokio::time::timeout(Duration::from_secs(60), async {
        let _ = lane.stop_session().await;
        while crate::sidecar::is_lane_busy(id).await {
            if events.recv().await.is_none() {
                return Err(running());
            }
        }
        Ok(())
    })
    .await
    .map_err(|_| {
        Fault::new(
            "session_running",
            "The session's turn did not end after Stop",
        )
    })?
}

pub(super) async fn stop(ctx: IpcContext, path: &str) -> Result<(), Fault> {
    let peers = hosted(path);
    let (window, devices) = tokio::join!(
        pool_action(ctx, json!({"action":"stop","sessionPath":path})),
        try_join_all(
            peers
                .into_iter()
                .filter(|p| p["busy"] == true)
                .map(stop_peer)
        )
    );
    window?;
    devices?;
    Ok(())
}

async fn edit_journal(ctx: &IpcContext, path: &str, title: Option<&str>) -> Result<(), Fault> {
    let edit = serde_json::from_value(json!({
        "profile":ctx.user_data,"bots":binding().bots,"sessionRef":path,
        "op":if title.is_some(){"rename"}else{"delete"},"title":title
    }))
    .map_err(Fault::internal)?;
    sessions::blocking(move || catalog::edit(edit)).await?;
    owner_changed();
    Ok(())
}

/// Claims this computer's session `path` for one change. A journal's ref names no conversation, so the ids its tabs
/// open it by are read from the journal and claimed with it, before anyone looks for its holder. Returns those ids too:
/// a deletion names them to the page that asked, and the journal is gone by then.
async fn claim(ctx: &IpcContext, path: &str) -> Result<(Mutation, Vec<String>), Fault> {
    let mut claim = Mutation::begin(path, None)?;
    let mut names = Vec::new();
    if path.starts_with("momo-journal:")
        && let Some(profile) = ctx.user_data.clone()
    {
        let reference = path.to_owned();
        names =
            sessions::blocking(move || Ok(catalog::journal_names(&profile, &reference))).await?;
        for id in &names {
            claim.extend(id, None)?;
        }
    }
    Ok((claim, names))
}

/// Records every session a paired computer landed here as this computer's, before its file moves on or goes. The
/// sender asks later who owns it, and a missing file would read as a transfer that never landed.
pub(super) async fn settle_landed(ctx: &IpcContext) -> Result<(), Fault> {
    let Some(profile) = ctx.user_data.clone() else {
        return Ok(());
    };
    sessions::blocking(move || crate::remote::handoff::recover(&profile)).await
}

pub(super) async fn rename(ctx: IpcContext, path: &str, name: &str) -> Result<(), Fault> {
    let (mut lock, _) = claim(&ctx, path).await?;
    let row = if path.starts_with("momo-journal:") || path.starts_with("momo-live:") {
        listing::catalog_row(ctx.clone(), path).await?
    } else {
        Value::Null
    };
    let owner = row["ownerTabId"].as_str();
    let path = row["viewPath"]
        .as_str()
        .or(row["path"].as_str())
        .unwrap_or(path);
    lock.extend(path, None)?;
    if owner.is_none() && path.starts_with("momo-journal:") {
        return edit_journal(&ctx, path, Some(name)).await;
    }
    let peer = match owner {
        Some(owner) => listing::hosted_lanes()
            .into_iter()
            .find(|p| p["tabId"] == owner),
        None => hosted(path).into_iter().find(|p| {
            p["processAlive"] == true
                || !matches!(p["status"].as_str(), Some("asleep" | "exited" | "error"))
        }),
    };
    if let Some(peer) = peer {
        let lane = peer["lane"]
            .as_str()
            .and_then(crate::sidecar::local_lane)
            .filter(|_| matches!(peer["status"].as_str(), Some("ready" | "running")))
            .ok_or_else(|| Fault::new("session_starting", "Session is still starting"))?;
        lane.rename_session(path, name).await?;
    } else {
        pool_action(
            ctx,
            json!({"action":"rename","sessionPath":path,"name":name,"owner":owner}),
        )
        .await?;
    }
    changed(vec![path.into()]);
    Ok(())
}

async fn remove_stock(index: &Binding, path: &str) -> Result<(), Fault> {
    let file = index.stock_path(path)?;
    stock(index, "sessions.delete", &file, None).await?;
    changed(vec![file]);
    Ok(())
}

// Isolated omp launches override PI_CODING_AGENT_DIR. Resolve only the
// fixed account layout under this host's profile, including residual files
// after account removal. Stock still checks the file and all companions.
pub(super) fn stock_index(
    mut index: Binding,
    profile: Option<&Path>,
    path: &str,
) -> Result<Option<Binding>, Fault> {
    let Some(profile) = profile else {
        return Ok(Some(index));
    };
    #[cfg(windows)]
    let profile = PathBuf::from(
        crate::agentctl::service::host::windows_session_path(profile.to_str().ok_or_else(invalid)?)
            .ok_or_else(invalid)?,
    );
    #[cfg(windows)]
    let profile = profile.as_path();
    let accounts = profile.join("accounts").join("omp");
    let file = Path::new(path);
    if let Ok(relative) = file.strip_prefix(&accounts) {
        let id = relative
            .iter()
            .next()
            .and_then(|id| id.to_str())
            .filter(|id| {
                id.starts_with("acc_") && crate::accounts::validate_safe_segment(id).is_ok()
            })
            .ok_or_else(invalid)?;
        let root = accounts.join(id).join("sessions");
        if !file.starts_with(&root) {
            return Err(invalid());
        }
        // A removed profile has no journal or companions left. Never follow
        // a replacement folder (including Windows junctions) into another account.
        let mut folder = profile.to_owned();
        for part in root.strip_prefix(profile).map_err(|_| invalid())? {
            folder.push(part);
            let Some(meta) = metadata(&folder)? else {
                return Ok(None);
            };
            if !meta.is_dir() || momo_base::fs::disk::linked(&meta) {
                return Err(invalid());
            }
        }
        index.sessions_root = Some(root);
    }
    Ok(Some(index))
}

async fn cleanup_stock_file<F: Future<Output = Result<(), Fault>>>(
    bot: bool,
    mut remove: impl FnMut() -> F,
) -> Result<(), Fault> {
    // Stock already treats ENOENT as success. A scanner or a just-exited
    // process may briefly deny deletion even after every owner has closed.
    let started = tokio::time::Instant::now();
    let mut delays = [25, 75, 150].into_iter();
    while let Err(error) = remove().await {
        if let Some(ms) = delays.next()
            && started.elapsed() < Duration::from_secs(1)
            && matches!(
                error.code.as_ref(),
                "port_error" | "io" | "invalid_session_path"
            )
        {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            continue;
        }
        if !bot {
            return Err(error);
        }
        return Err(Fault::new(
            "bot_session_file",
            format!(
                "Could not remove the closed session file: {}",
                error.message
            ),
        )
        .marked());
    }
    Ok(())
}

/// Asked last, once `Mutation` refuses new opens: a deletion nobody asked for gives way to whoever is opening the
/// session or was just refused (its worktree was being removed), though no tab holds it.
fn spared(path: &str, payload: &Value) -> Result<(), Fault> {
    if payload["onlyIfClosed"] == true && deleted::asked(path) {
        return Err(running());
    }
    Ok(())
}

// The host checks its own holders. A device cannot know about a reopen in
// another window or on another computer between the tab close and deletion.
fn peer_delete(path: &str, payload: &Value, bot: bool) -> (&'static str, Value) {
    let mut params = json!({"sessionPath":path});
    if bot && path.ends_with(".jsonl") {
        params["botCleanup"] = json!(true);
    }
    for key in ["backend", "resumeHandle"] {
        if let Some(value) = payload.get(key) {
            params[key] = value.clone();
        }
    }
    let method = if payload["onlyIfClosed"] == true {
        "sessions.deleteIfClosed"
    } else {
        "sessions.delete"
    };
    (method, params)
}

/// The names a paired computer said its deletion took. A host from before that answer sends null: none.
fn answered_names(answer: &Value) -> impl Iterator<Item = String> + '_ {
    answer["sessionPaths"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
}

/// Returns every name the deleted conversation went by, as its owning computer verified them.
async fn remove(
    ctx: IpcContext,
    path: &str,
    payload: &Value,
    bot: bool,
) -> Result<Vec<String>, Fault> {
    require_file(path)?;
    let device = device(payload);
    let (mut lock, mut names) = match device {
        Some(_) => (Mutation::begin(path, device)?, Vec::new()),
        None => claim(&ctx, path).await?,
    };
    names.push(path.to_owned());
    if device.is_none() && deleted::pending(path, None) {
        return Err(Fault::new(
            "handoff_pending",
            "The other computer has not confirmed the handoff",
        ));
    }
    let row = if device.is_none() && path.starts_with("momo-journal:") {
        listing::catalog_row(ctx.clone(), path).await?
    } else {
        Value::Null
    };
    let path = if row["ownerTabId"].is_string() {
        let id = row["viewPath"].as_str().ok_or_else(running)?;
        lock.extend(id, None)?;
        id
    } else if let Some(journal) = row["path"].as_str() {
        if !journal.starts_with("momo-journal:") {
            return Err(invalid());
        }
        spared(journal, payload)?;
        edit_journal(&ctx, journal, None).await?;
        if !bot {
            forget_deleted_bot_chats();
        }
        names.push(journal.to_owned());
        notify_deleted(journal, None, None);
        return Ok(names);
    } else {
        path
    };

    let (target, mut closed) = close(ctx.clone(), path, device, payload).await?;
    if device.is_none() {
        spared(path, payload)?;
    }
    let backend = if let Some(host) = device {
        let (method, params) = peer_delete(path, payload, bot);
        names.extend(answered_names(&request(host, method, params, None).await?));
        DeleteOwner::verified(path, payload).map(|o| o.backend)
    } else if let Some(Native::Unwritten) = target {
        changed(vec![path.into()]);
        owner_changed();
        None
    } else if let Some(Native::Journal(target)) = target {
        let backend = target.backend;
        let profile_root = ctx.user_data.clone().ok_or_else(invalid)?;
        let mut native_id = path.to_owned();
        let mut target = target;
        if matches!(backend, BackendId::ProviderCli(_))
            && crate::agent::journal::is_pending_native_id(path)
        {
            let profile = profile_root.clone();
            let pending = native_id.clone();
            if let Some(confirmed) =
                sessions::blocking(move || catalog::promoted_native(&profile, backend, &pending))
                    .await?
            {
                lock.extend(&confirmed, None)?;
                spared(&confirmed, payload)?;
                // Never take the promoted conversation from a tab that reopened it.
                let payload = json!({"onlyIfClosed":true,"backend":backend,"resumeHandle":{"backend":backend,"nativeId":confirmed}});
                let Some(Native::Journal(confirmed_owner)) =
                    close(ctx, &confirmed, None, &payload).await?.0
                else {
                    return Err(invalid());
                };
                target = confirmed_owner;
                native_id = confirmed;
            }
        }
        let input = catalog::DeleteNative {
            native_id,
            profile_root,
            target,
        };
        let result = sessions::blocking(move || catalog::delete_native(input)).await?;
        result.record(backend, Some(path));
        names.extend(result.native_id);
        let mut forget = vec![path.into(), result.journal_ref];
        forget.extend(result.pending_native_id);
        forget.extend(result.pending_journal_ref);
        names.extend_from_slice(&forget);
        changed(forget);
        owner_changed();
        Some(backend)
    } else {
        // Resolve on the owning computer. Keep the mutation claim through
        // retries and re-check the fixed account layout on each attempt.
        let index = binding();
        let file = opening::local_file(path, cfg!(windows)).ok_or_else(invalid)?;
        settle_landed(&ctx).await?;
        cleanup_stock_file(bot, || async {
            spared(&file, payload)?;
            let Some(index) = stock_index(index.clone(), ctx.user_data.as_deref(), &file)? else {
                changed(vec![file.clone()]);
                return Ok(());
            };
            remove_stock(&index, &file).await
        })
        .await?;
        None
    };
    deleted::add_of(path, device, backend);
    // A paired delete runs here on the owning computer too. Its viewer must
    // never prune a local chat with the same id. Whole-bot cleanup owns its plan.
    if device.is_none() && !bot {
        forget_deleted_bot_chats();
    }
    notify_deleted(path, device, backend);
    closed.0.clear();
    names.push(path.to_owned());
    Ok(names)
}

/// The names are sorted, each once.
pub(super) async fn delete(
    ctx: IpcContext,
    path: &str,
    payload: &Value,
    bot: bool,
) -> Result<Vec<String>, Fault> {
    let result = remove(ctx, path, payload, bot).await.map(|mut names| {
        names.sort_unstable();
        names.dedup();
        names
    });
    let (outcome, reason) = match &result {
        Ok(_) => ("deleted", None),
        Err(f) if matches!(f.code.as_ref(), "io" | "port_error" | "internal") => {
            ("failed", Some(f.message.as_str()))
        }
        Err(f) => ("refused", Some(f.code.as_ref())),
    };
    log("session-delete", outcome, path, device(payload), reason);
    result
}

const HANDOFF_TIMEOUT: Option<u64> = Some(120_000);
const PART_BYTES: usize = 4 * 1024 * 1024;

struct Part {
    rel: String,
    file: PathBuf,
    size: u64,
}

fn metadata(path: &Path) -> Result<Option<fs::Metadata>, Fault> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Fault::io(e)),
    }
}

fn artifacts(parts: &mut Vec<Part>, dir: &Path, prefix: &str) -> Result<(), Fault> {
    for entry in fs::read_dir(dir).map_err(Fault::io)? {
        let entry = entry.map_err(Fault::io)?;
        let file = entry.path();
        let meta = fs::symlink_metadata(&file).map_err(Fault::io)?;
        let rel = format!(
            "{prefix}/{}",
            entry.file_name().to_str().ok_or_else(invalid)?
        );
        if meta.is_dir() {
            artifacts(parts, &file, &rel)?;
        } else if meta.is_file() {
            parts.push(Part {
                rel,
                file,
                size: meta.len(),
            });
        }
    }
    Ok(())
}

/// Stock's journal, the sibling artifacts folder, and only the content-addressed
/// blobs the journal references. The receiver keeps stock's missing-image behavior.
fn manifest(root: &Path, path: &Path, blobs: &Path) -> Result<Vec<Part>, Fault> {
    use std::io::BufRead;
    let root = root.canonicalize().map_err(Fault::io)?;
    let file = path.canonicalize().map_err(Fault::io)?;
    let (journal, meta) = sessions::search::open_journal(&root, &file).ok_or_else(invalid)?;
    let sibling = file.with_extension("");
    if sibling == file || sibling.file_name().is_none() {
        return Err(invalid());
    }
    let mut parts = vec![Part {
        rel: "session.jsonl".into(),
        file,
        size: meta.len(),
    }];
    if metadata(&sibling)?.is_some_and(|m| m.is_dir()) {
        artifacts(&mut parts, &sibling, "artifacts")?;
    }
    let mut seen = HashSet::new();
    for line in std::io::BufReader::new(journal).split(b'\n') {
        let bytes = line.map_err(Fault::io)?;
        for reference in String::from_utf8_lossy(&bytes)
            .split("blob:sha256:")
            .skip(1)
        {
            let Some(hash) = reference.get(..64).filter(|s| {
                s.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            }) else {
                continue;
            };
            if !seen.insert(hash.to_owned()) {
                continue;
            }
            let file = blobs.join(hash);
            if let Some(meta) = metadata(&file)?.filter(|m| m.is_file()) {
                parts.push(Part {
                    rel: format!("blobs/{hash}"),
                    file: file.canonicalize().map_err(Fault::io)?,
                    size: meta.len(),
                });
            }
        }
    }
    Ok(parts)
}

/// The link supplies the sender, this profile supplies storage, and only stock
/// decides where to install the journal. Never forward the peer's raw object.
pub(super) async fn receive(ctx: IpcContext, method: &str, params: &Value) -> Result<Value, Fault> {
    use crate::remote::handoff;
    let invalid = || Fault::invalid_params("Invalid session handover");
    let text = |key: &str, max: usize| {
        params[key]
            .as_str()
            .filter(|s| !s.is_empty() && !s.contains('\0') && s.encode_utf16().count() <= max)
            .map(str::to_owned)
            .ok_or_else(invalid)
    };
    if method == "sessions.handoff.folder" {
        let cwd = text("cwd", 4096)?;
        let origin = if params["origin"].is_null() {
            None
        } else {
            Some(text("origin", 2048)?)
        };
        if origin.is_none() {
            let folder = (absolute(&cwd)
                && tokio::fs::metadata(&cwd).await.is_ok_and(|m| m.is_dir()))
            .then_some(cwd);
            return Ok(json!({"folder":folder}));
        }
        let projects =
            crate::routines::sidebar_projects::ipc_command(ctx, vec![json!({"action":"get"})])
                .await
                .ok()
                .flatten()
                .unwrap_or_default();
        let candidates = projects["projects"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|p| p["missing"] != true)
            .filter_map(|p| p["path"].as_str().map(str::to_owned))
            .collect();
        let git = git_runner().await?;
        let runner = crate::git::run::Git::new(git.clone(), Scope::detached());
        let folder = handoff::folder(
            handoff::FolderParams {
                git,
                cwd,
                origin,
                candidates,
            },
            &runner,
        )
        .await;
        return Ok(json!({"folder":folder}));
    }
    let of = handoff::Of {
        id: text("id", 64)?,
        from: ctx.caller.device_id.ok_or_else(invalid)?,
        user_data: ctx.user_data.ok_or_else(invalid)?,
    };
    match method {
        "sessions.handoff.put" => {
            let part = handoff::Put {
                of,
                rel: text("rel", 1024)?,
                offset: params["offset"]
                    .as_u64()
                    .filter(|n| *n <= 1 << 30)
                    .ok_or_else(invalid)?,
            };
            let data = params["dataBase64"]
                .as_str()
                .filter(|s| s.len() <= PART_BYTES.div_ceil(3) * 4)
                .ok_or_else(invalid)?;
            let bytes = STANDARD.decode(data).map_err(|_| invalid())?;
            if bytes.len() > PART_BYTES {
                return Err(invalid());
            }
            sessions::blocking(move || handoff::put(&part, &bytes)).await
        }
        "sessions.handoff.commit" => {
            let cwd = text("cwd", 4096)?;
            let file_name = text("fileName", 255)?;
            if !absolute(&cwd) {
                return Err(invalid());
            }
            let paths = stock(&binding(), "sessions.handoff_paths", "", Some(&cwd)).await?;
            let landing = handoff::Commit {
                of,
                cwd,
                file_name,
                session_dir: paths["sessionDir"].as_str().ok_or_else(invalid)?.into(),
                blobs_dir: paths["blobsDir"].as_str().ok_or_else(invalid)?.into(),
            };
            // The path may be one this computer handed the session away from. That hand-over's deletion, or any other
            // change of it, ends before the session lands, and a copy the deletion left behind goes first. Only a
            // transfer that may land now makes it go: a landed one's file is the session itself.
            let target = landing.target()?.into_os_string();
            let target = target.into_string().map_err(|_| invalid())?;
            let _claim = Mutation::begin(&target, None)?;
            let (landing, answered) = sessions::blocking(move || {
                let answered = handoff::answered(&landing)?;
                Ok((landing, answered))
            })
            .await?;
            let result = match answered {
                Some(answer) => answer,
                None => {
                    // Refused while a removal has the project's folder, before anything here changes: the transfer
                    // stays staged, and the sender lands it later or takes the session back.
                    momo_base::disk::arriving(Path::new(&landing.cwd)).await?;
                    if deleted::handed_away(&target) && metadata(Path::new(&target))?.is_some() {
                        remove_stock(&binding(), &target).await?;
                    }
                    sessions::blocking(move || handoff::commit(&landing)).await?
                }
            };
            if let Some(path) = result["sessionPath"].as_str() {
                changed(vec![path.to_owned()]);
            }
            Ok(result)
        }
        "sessions.handoff.abort" => sessions::blocking(move || handoff::abort(&of)).await,
        _ => Err(invalid()),
    }
}

async fn send_part(host: &str, id: &str, part: Part) -> Result<(), Fault> {
    let mut file = sessions::blocking(move || {
        let source = sessions::open_checked(&part.file).ok_or_else(invalid)?;
        let meta = source.metadata().map_err(Fault::io)?;
        if !meta.is_file() || meta.len() != part.size {
            return Err(invalid());
        }
        Ok(tokio::fs::File::from_std(source))
    })
    .await?;
    let mut bytes = vec![0; part.size.min(PART_BYTES as u64) as usize];
    let mut offset = 0;
    loop {
        let n = (part.size - offset).min(PART_BYTES as u64) as usize;
        file.read_exact(&mut bytes[..n]).await.map_err(Fault::io)?;
        request(
            host,
            "sessions.handoff.put",
            json!({"id":id,"rel":part.rel,"offset":offset,
            "dataBase64":STANDARD.encode(&bytes[..n])}),
            HANDOFF_TIMEOUT,
        )
        .await?;
        offset += n as u64;
        if offset == part.size {
            return Ok(());
        }
    }
}

async fn transfer(path: &str, id: &str, host: &str, cwd: &str) -> Result<String, Fault> {
    let index = binding();
    let source = PathBuf::from(index.stock_path(path)?);
    let answer = stock(&index, "sessions.handoff_paths", path, None).await?;
    let root = index.sessions_root.ok_or_else(invalid)?;
    let blobs = PathBuf::from(answer["blobsDir"].as_str().ok_or_else(invalid)?);
    let parts = sessions::blocking(move || manifest(&root, &source, &blobs)).await?;
    for part in parts {
        send_part(host, id, part).await?;
    }
    let reply = request(
        host,
        "sessions.handoff.commit",
        json!({"id":id,"fileName":file_name(path),"cwd":cwd}),
        HANDOFF_TIMEOUT,
    )
    .await?;
    match deleted::settle_reply(path, id, HandoffRequest::Commit, &reply) {
        Settlement::Moved { path } => Ok(path),
        _ => Err(Fault::new(
            "handoff_failed",
            "The host did not confirm a session path",
        )),
    }
}

async fn finish(path: &str, host: &str) {
    if let Err(e) = remove_stock(&binding(), path).await {
        log(
            "session-handoff",
            "failed",
            path,
            Some(host),
            Some(&format!("left its copy: {}", e.message)),
        );
    }
    notify_deleted(path, None, None);
    emit("sessions.hostStale", json!({"device":host}));
    log("session-handoff", "moved", path, Some(host), None);
}

/// The sender may restore its file only on a durable abort. A lost commit
/// reply followed by a positive receipt is as final as the original commit.
async fn reconcile(path: &str, id: &str, host: &str) -> (Settlement, bool) {
    let reply = request(
        host,
        "sessions.handoff.abort",
        json!({"id":id}),
        HANDOFF_TIMEOUT,
    )
    .await;
    match reply {
        Ok(reply) => {
            let settled = deleted::settle_reply(path, id, HandoffRequest::Abort, &reply);
            if matches!(settled, Settlement::Aborted) {
                changed(vec![path.to_owned()]);
            }
            let retry = matches!(settled, Settlement::Pending);
            (settled, retry)
        }
        Err(f) => {
            log(
                "session-handoff",
                "pending",
                path,
                Some(host),
                Some(&f.message),
            );
            (
                Settlement::Pending,
                !matches!(f.code.as_ref(), "remote_offline" | "remote_unknown_device"),
            )
        }
    }
}

/// A previous generation may never have received its commit reply. Only the
/// authenticated destination can settle the pending tombstone.
pub fn resume_handoffs(host: &str) {
    for (path, id) in deleted::pending_for(host) {
        ask(path, id, host.to_owned(), false);
    }
}

/// The questions under way, one per transfer. A notice for one of them (its computer's link came up) is kept until it
/// asks again.
static ASKS: std::sync::LazyLock<Mutex<HashMap<String, Arc<Notify>>>> =
    std::sync::LazyLock::new(Default::default);

struct Ask {
    id: String,
    due: Arc<Notify>,
    listed: bool,
}

impl Ask {
    /// None: the transfer is being asked about already, and that question asks once more.
    fn begin(id: &str) -> Option<Self> {
        let mut asks = ASKS.relock();
        if let Some(due) = asks.get(id) {
            due.notify_one();
            return None;
        }
        let due = Arc::new(Notify::new());
        asks.insert(id.to_owned(), due.clone());
        Some(Self {
            id: id.to_owned(),
            due,
            listed: true,
        })
    }

    /// Waits until the transfer is to be asked about again: a minute later with `retry`, sooner when its link comes
    /// up. False without either: the next link starts a new question. A link that came up since the last answer is
    /// seen under the lock that ends this one, so its notice is never lost.
    async fn again(&mut self, retry: bool) -> bool {
        if retry {
            let _ = tokio::time::timeout(Duration::from_secs(60), self.due.notified()).await;
            return true;
        }
        let mut asks = ASKS.relock();
        if self.due.notified().now_or_never().is_some() {
            return true;
        }
        asks.remove(&self.id);
        self.listed = false;
        false
    }
}

impl Drop for Ask {
    fn drop(&mut self) {
        if self.listed {
            ASKS.relock().remove(&self.id);
        }
    }
}

/// Asks `host` who owns the pending transfer until it answers or its link is gone. The claim comes first: whoever
/// holds the session, a transfer still uploading among them, is waited for and never aborted.
fn ask(path: String, id: String, host: String, asked: bool) {
    let Some(mut ask) = Ask::begin(&id) else {
        return;
    };
    tokio::spawn(async move {
        if asked {
            ask.again(true).await;
        }
        loop {
            let claim = Mutation::wait(&path).await;
            if !deleted::pending(&path, Some(&id)) {
                break;
            }
            let (result, retry) = reconcile(&path, &id, &host).await;
            match result {
                Settlement::Moved { .. } => {
                    finish(&path, &host).await;
                    break;
                }
                Settlement::Aborted => break,
                Settlement::Pending => {}
            }
            drop(claim);
            if !ask.again(retry).await {
                break;
            }
        }
    });
}

pub(super) async fn hand_off(ctx: IpcContext, path: &str, host: &str) -> Result<Value, Fault> {
    pool_action(
        ctx.clone(),
        json!({"action":"handoffWindow","sessionPath":path}),
    )
    .await?;
    let _lock = Mutation::begin(path, None)?;
    if deleted::has(path, None) {
        return Err(Fault::new(
            "session_deleted",
            "The session was deleted or handed to another computer",
        ));
    }
    settle_landed(&ctx).await?;
    let stored = stored_folder(&ctx, path).await?;
    let cwd = stored["folder"].as_str().ok_or_else(invalid)?;
    let origin = match git_runner().await {
        Ok(runner) => {
            crate::remote::origin_of(&crate::git::run::Git::new(runner, Scope::detached()), cwd)
                .await
        }
        Err(_) => None,
    };
    let target = request(
        host,
        "sessions.handoff.folder",
        json!({"cwd":cwd,"origin":origin}),
        None,
    )
    .await?;
    let folder = target["folder"]
        .as_str()
        .filter(|f| !f.is_empty())
        .ok_or_else(|| {
            Fault::new(
                "handoff_project_missing",
                format!("That computer has no folder for {}", file_name(cwd)),
            )
        })?;
    let (_, mut closed) = close(ctx.clone(), path, None, &Value::Null).await?;
    let id = momo_remote::web::uploads::uuid();
    deleted::begin_handoff(path, &id, host)?;
    changed(vec![path.into()]);
    let moved = match transfer(path, &id, host, folder).await {
        Ok(moved) => moved,
        Err(e) => {
            let (result, again) = reconcile(path, &id, host).await;
            if again {
                ask(path.into(), id, host.into(), true);
            }
            match result {
                Settlement::Moved { path } => path,
                Settlement::Aborted => {
                    log(
                        "session-handoff",
                        "failed",
                        path,
                        Some(host),
                        Some(&e.message),
                    );
                    return Err(Fault::new("handoff_failed", e.message));
                }
                Settlement::Pending => {
                    return Err(Fault::new(
                        "handoff_pending",
                        format!(
                            "The other computer stopped answering; the session waits until it does ({})",
                            e.message
                        ),
                    ));
                }
            }
        }
    };
    finish(path, host).await;
    closed.0.clear();
    let mut result = json!({"device":host,"sessionPath":moved,"cwd":folder});
    let opened = pool_action(ctx, json!({"action":"spawn","payload":result}))
        .await
        .unwrap_or_else(|e| {
            log(
                "session-handoff",
                "failed",
                path,
                Some(host),
                Some(&format!("opening the moved session: {}", e.message)),
            );
            Value::Null
        });
    result["tabId"] = opened["tabId"]
        .as_str()
        .or(opened["ownerTabId"].as_str())
        .into();
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agentctl::{journal, runtime, service};

    fn bot_control(
        profile: &Path,
        id: u64,
    ) -> (
        std::sync::Arc<crate::ports::Port<service::host::HostState>>,
        service::AgentControl,
    ) {
        let (events, _tx, _frames) = Events::capture();
        let port =
            crate::ports::Port::open(&events, id, service::host::HostState::default()).unwrap();
        let files = service::Files {
            bots: Some(profile.join("bots.json")),
            ..Default::default()
        };
        let control = service::AgentControl::new(
            port.clone(),
            Default::default(),
            &files,
            Default::default(),
            journal::system_clock(),
        )
        .unwrap();
        runtime::start(control.clone(), port.id(), Default::default());
        (port, control)
    }

    #[tokio::test]
    async fn deleted_chats_match_the_live_record_by_alias_and_by_local_stock_id() {
        let _guard = crate::TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path();
        let sessions = profile.join("sessions");
        fs::create_dir_all(&sessions).unwrap();
        let original = sessions.join("2026_alias.jsonl");
        #[cfg(unix)]
        let alias = {
            let link = profile.join("linked");
            std::os::unix::fs::symlink(&sessions, &link).unwrap();
            link.join("2026_alias.jsonl").to_string_lossy().into_owned()
        };
        #[cfg(windows)]
        // Vary the verbatim parent, preserving the case of the missing file.
        let alias = format!(
            r"{}\.\2026_alias.jsonl",
            sessions.canonicalize().unwrap().display()
        );
        let moved = profile.join("before-move.jsonl");
        let kept = profile.join("peer-only.jsonl");
        let file = profile.join("bots.json");
        fs::write(
            &file,
            json!([{
                "id":"helper", "name":"Helper", "folder":profile.join("bots/helper"),
                "sessions":[alias, moved, kept],
                "chatPins":[{"path":moved,"id":"pin-712"},{"path":kept,"id":"peer-712"}]
            }])
            .to_string(),
        )
        .unwrap();
        let (port, control) = bot_control(profile, 77_713);
        // The snapshot predates all three deletions. Only the local two may affect this bot.
        deleted::add_of(&original.to_string_lossy(), None, None);
        deleted::add_of(
            &sessions.join("2026_pin-712.jsonl").to_string_lossy(),
            None,
            None,
        );
        deleted::add_of(
            &sessions.join("2026_peer-712.jsonl").to_string_lossy(),
            Some("peer"),
            None,
        );
        runtime::runtime_of(port.id())
            .unwrap()
            .forget_deleted_bot_chats();
        port.close();
        let bots = control.bots();
        let bot = bots.find("helper").unwrap();
        assert_eq!(bot.sessions, [kept.to_string_lossy()]);
        assert_eq!(bot.chat_pins.len(), 1);
        assert_eq!(bot.chat_pins[0].id, "peer-712");
    }

    #[tokio::test]
    async fn deleting_a_stored_worker_journal_prunes_only_the_local_bot_link() {
        use crate::agent::backends::direct_api::ConversationMessage;
        use crate::agent::journal::{JournalEntry, JournalHeader, JournalStore};
        let _guard = crate::TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path();
        let backend = BackendId::DirectApi(crate::agent::DirectApiProvider::Anthropic);
        let id = "cc516dbf-e153-463a-8421-62f2a2d7c712";
        let path = catalog::journal_ref(backend, id);
        let store = JournalStore::new(profile.join("agent-journals"));
        let mut header = JournalHeader::new(id, backend);
        header.cwd = Some(profile.to_owned());
        store.create_new(&header).unwrap();
        store
            .append_entry(
                id,
                &JournalEntry::Message {
                    seq: 1,
                    timestamp_ms: 1,
                    message: ConversationMessage::user("Worker"),
                },
            )
            .unwrap();
        let file = profile.join("bots.json");
        fs::write(
            &file,
            json!([{
                "id":"helper", "name":"Helper", "folder":profile.join("bots/helper"),
                "workers":[{"session":path},{"session":path,"device":"peer"}]
            }])
            .to_string(),
        )
        .unwrap();
        let (port, control) = bot_control(profile, 77_714);
        let previous = INDEX.relock().replace(Binding {
            control_port: Some(port.id()),
            profile: Some(profile.into()),
            bots: Some(json!({"root":profile.join("bots"),"file":file})),
            ..Binding::default()
        });
        let result = super::super::tests::worker_delete(profile, json!({"sessionPath":path})).await;
        *INDEX.relock() = previous;
        port.close();
        result.unwrap();
        assert!(deleted::has(&path, None));
        assert_eq!(control.bots().find("helper").unwrap().workers.len(), 1);
        let reopened = journal::bots::Bots::new(Some(file));
        let workers = &reopened.find("helper").unwrap().workers;
        assert_eq!(workers.len(), 1);
        assert_eq!(workers[0].device.as_deref(), Some("peer"));
    }

    #[tokio::test]
    async fn worker_delete_refreshes_the_owner_catalog_and_the_requesting_devices_feed() {
        let _guard = crate::TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let (events, _tx, mut frames) = Events::capture();
        let previous = INDEX.relock().replace(Binding {
            index: Some("desktop".into()),
            events: Some(events),
            ..Default::default()
        });
        let backend = BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex);
        let path = "worker-delete-notice";
        let payload = json!({"sessionPath":path,"backend":backend,"onlyIfClosed":true,
            "resumeHandle":crate::agent::ResumeHandle::new(backend,path)});
        let result = super::super::tests::worker_delete(dir.path(), payload).await;
        // A successful paired response uses this same notification on the requester.
        notify_deleted(path, Some("peer"), Some(backend));
        *INDEX.relock() = previous;
        result.unwrap();
        let mut notices = Vec::new();
        while let Ok(frame) = frames.try_recv() {
            notices.push(serde_json::from_slice::<Value>(frame.parts().0).unwrap());
        }
        assert!(
            notices
                .iter()
                .any(|n| n["event"] == "sessions.changed" && n["data"]["index"] == "desktop")
        );
        assert!(notices.iter().any(|n| n["event"] == "sessions.deleted"
            && n["data"]["sessionPath"] == path
            && n["data"]["device"].is_null()));
        assert!(
            notices
                .iter()
                .any(|n| n["event"] == "sessions.hostStale" && n["data"]["device"] == "peer")
        );
    }

    #[test]
    fn a_paired_deletion_passes_on_the_names_its_host_verified_and_takes_an_older_hosts_null() {
        let names = |answer: Value| answered_names(&answer).collect::<Vec<_>>();
        let answer = json!({"sessionPaths":["thread", "momo-journal:codex:j", "", 7]});
        assert_eq!(names(answer), ["thread", "momo-journal:codex:j"]);
        for older in [Value::Null, json!(true), json!({"sessionPaths":"thread"})] {
            assert!(names(older).is_empty());
        }
    }

    #[test]
    fn worker_deletion_keeps_the_closed_guard_and_native_owner_on_the_peer() {
        let owner =
            json!({"backend":{"kind":"provider_cli","provider":"codex"},"nativeId":"thread"});
        let payload = json!({"device":"peer","backend":owner["backend"],"resumeHandle":owner,"onlyIfClosed":true});
        let (method, params) = peer_delete("thread", &payload, false);
        assert_eq!(method, "sessions.deleteIfClosed");
        assert_eq!(
            params,
            json!({"sessionPath":"thread","backend":owner["backend"],"resumeHandle":owner})
        );
        assert_eq!(peer_delete("/s/worker.jsonl", &payload, false).0, method);
        assert_eq!(
            peer_delete("/s/person.jsonl", &Value::Null, false).0,
            "sessions.delete"
        );
    }

    #[tokio::test]
    async fn omp_worker_delete_uses_the_owning_root_for_stop_and_retirement() {
        let _guard = crate::TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path();
        let previous = INDEX.relock().replace(Binding {
            profile: Some(profile.into()),
            bots: Some(json!({"root":profile.join("bots"),"file":profile.join("bots.json")})),
            sessions_root: Some(profile.join("default/sessions")),
            stock_request: Some(|method, params| {
                let file = Path::new(params["sessionPath"].as_str().unwrap());
                let root = Path::new(params["sessionsRoot"].as_str().unwrap());
                if file.parent().and_then(Path::parent) != Some(root) {
                    return Err(invalid());
                }
                match method {
                    "sessions.list_directory" => return Ok(json!([{"path":file, "cwd":root.join("project"),"id":"01a27200-0000-7000-8000-000000000001"}])),
                    "sessions.messages" => return Ok(json!([{"role":"assistant","content":"Result: ok"}])),
                    "sessions.delete" => {},
                    _ => panic!("unexpected {method}"),
                }
                fs::remove_file(file).map_err(Fault::io)?;
                Ok(Value::Null)
            }),
            ..Default::default()
        });
        let mut results = Vec::new();
        let mut spared = None;
        for (mode, payload) in [
            (
                "stop",
                json!({"backend":{"kind":"omp"},"resumeHandle":null}),
            ),
            ("auto", json!({"onlyIfClosed":true})),
        ] {
            let file = profile
                .join("accounts/omp/acc_123/sessions")
                .join(mode)
                .join("2026-12-14_01a27200-0000-7000-8000-000000000001.jsonl");
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(&file, "{}").unwrap();
            let mut target = payload;
            target["sessionPath"] = json!(file);
            let history = isolated_worker(file.to_str().unwrap()).await;
            // Someone was refused while its worktree went: only a deletion a person asked for still takes it.
            deleted::ask(file.to_str().unwrap(), None);
            if mode == "auto" {
                let result = super::super::tests::worker_delete(profile, target.clone()).await;
                spared = Some((result.map_err(|f| f.code.to_string()), file.exists()));
                deleted::opened(file.to_str().unwrap());
            }
            let result = super::super::tests::worker_delete(profile, target).await;
            results.push((file, history, result));
        }
        let hidden = profile.join("accounts/omp/acc_123/sessions/hidden/2026-12-14_01a27200-0000-7000-8000-000000000001.jsonl");
        fs::create_dir_all(hidden.parent().unwrap()).unwrap();
        fs::write(&hidden, "{}").unwrap();
        crate::prefs::set(
            &profile.join("prefs.json").to_string_lossy(),
            "sidebar.agentHidden",
            json!([hidden]),
        )
        .unwrap();
        let refused = isolated_worker(hidden.to_str().unwrap()).await;
        *INDEX.relock() = previous;
        assert_eq!(spared, Some((Err("session_running".into()), true)));
        assert!(refused.is_none());
        assert!(hidden.exists());
        for (file, history, result) in results {
            let (row, messages) = history.expect("isolated worker history");
            assert_eq!(Path::new(&row.path), file);
            assert_eq!(messages.len(), 1);
            result.unwrap();
            assert!(!file.exists());
            assert!(deleted::has(file.to_str().unwrap(), None));
        }
    }

    #[tokio::test]
    async fn deleting_a_chat_preserves_another_bots_unwritten_registration() {
        verify_pending_collision(false).await;
    }

    #[tokio::test]
    async fn deleting_a_chat_preserves_another_bots_other_backend_registration() {
        verify_pending_collision(true).await;
    }

    async fn verify_pending_collision(other_backend: bool) {
        use crate::agent::ProviderCliKind;
        use crate::agent::journal::{JournalHeader, JournalStore, cli_journal_id};
        let _guard = crate::TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path();
        let folder = profile.join("bots/first");
        let other = profile.join("bots/second");
        let store = JournalStore::new(profile.join("agent-journals"));
        let backend = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
        let codex = BackendId::ProviderCli(ProviderCliKind::Codex);
        let (confirmed, pending, port_id) = if other_backend {
            (
                "550e8400-e29b-41d4-a716-446655440882",
                "momo-pending-other-882",
                77_882,
            )
        } else {
            (
                "550e8400-e29b-41d4-a716-446655440883",
                "momo-pending-unwritten-882",
                77_883,
            )
        };
        let id = cli_journal_id(backend, confirmed);
        let mut chat = JournalHeader::new(&id, backend);
        chat.cwd = Some(folder.clone());
        chat.metadata
            .insert("catalogNativeId".into(), confirmed.into());
        chat.metadata
            .insert("previousPendingId".into(), pending.into());
        store.create_new(&chat).unwrap();
        let other_id = cli_journal_id(codex, pending);
        if other_backend {
            let mut saved = JournalHeader::new(&other_id, codex);
            saved.cwd = Some(other.clone());
            store.create_new(&saved).unwrap();
        }
        let file = profile.join("bots.json");
        fs::write(
            &file,
            json!([
                {"id":"first","name":"First","folder":folder,"sessions":[confirmed]},
                {"id":"second","name":"Second","folder":other,"sessions":[pending]},
            ])
            .to_string(),
        )
        .unwrap();
        let (port, control) = bot_control(profile, port_id);
        let previous = INDEX.relock().replace(Binding {
            control_port: Some(port.id()),
            profile: Some(profile.into()),
            bots: Some(json!({"root":profile.join("bots"),"file":file})),
            ..Default::default()
        });
        let redirect = catalog::promoted_native(profile, backend, pending);
        let result =
            super::super::tests::worker_delete(profile, json!({"sessionPath":confirmed})).await;
        *INDEX.relock() = previous;
        port.close();
        result.unwrap();
        assert!(!store.path_for(&id).unwrap().exists());
        assert!(control.bots().find("first").unwrap().sessions.is_empty());
        assert_eq!(control.bots().find("second").unwrap().sessions, [pending]);
        assert!(!deleted::has(pending, None));
        assert!(!deleted::has(
            &catalog::journal_ref(backend, &cli_journal_id(backend, pending)),
            None
        ));
        assert_eq!(store.header(&other_id).unwrap().is_some(), other_backend);
        assert!(redirect.unwrap().is_none());
        let reopened = journal::bots::Bots::new(Some(file));
        assert_eq!(reopened.find("second").unwrap().sessions, [pending]);
    }

    /// The Bots panel's Chats deletes a chat no tab holds by its id alone: an empty New chat,
    /// a closed chat of every backend, and a stock chat in an isolated account. Only a chat
    /// this host's bot registry lists, with journals that verify as that bot's, may go.
    #[tokio::test]
    async fn bot_chats_no_tab_holds_delete_on_every_backend_and_nothing_else_does() {
        use crate::agent::journal::{JournalHeader, JournalStore, cli_journal_id};
        use crate::agent::{DirectApiProvider, ProviderCliKind};
        let _guard = crate::TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path();
        let folder = profile.join("bots").join("도우미");
        let elsewhere = profile.join("project");
        fs::create_dir_all(&folder).unwrap();
        fs::create_dir_all(&elsewhere).unwrap();
        let store = JournalStore::new(profile.join("agent-journals"));
        let write =
            |backend: BackendId, journal: &str, native: &str, cwd: &Path, more: &[(&str, &str)]| {
                let mut header = JournalHeader::new(journal, backend);
                header.cwd = Some(cwd.to_owned());
                if matches!(backend, BackendId::ProviderCli(_)) {
                    header
                        .metadata
                        .insert("catalogNativeId".into(), native.into());
                }
                for (key, value) in more {
                    header.metadata.insert((*key).into(), (*value).into());
                }
                store.create_new(&header).unwrap();
                store.root().join(format!("{journal}.jsonl"))
            };
        let cli = |kind| BackendId::ProviderCli(kind);
        let claude = cli(ProviderCliKind::ClaudeCode);
        let mut chats = Vec::new();
        for (backend, id) in [
            (claude, "8f0d3c1e-5b2a-4c7d-9e10-2a3b4c5d6e7f"),
            (
                cli(ProviderCliKind::Codex),
                "0199a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b",
            ),
            (cli(ProviderCliKind::Antigravity), "antigravity-bot-chat-1"),
        ] {
            let journal = cli_journal_id(backend, id);
            // An isolated account's conversation names its account in the journal.
            let file = write(
                backend,
                &journal,
                id,
                &folder,
                &[("accountId", "acc_0a1b2c3d4e5f")],
            );
            chats.push((id.to_owned(), Some(file)));
        }
        let direct = "direct:0f1e2d3c-4b5a-4968-8776-655443322110";
        let file = write(
            BackendId::DirectApi(DirectApiProvider::OpenAi),
            "0f1e2d3c-4b5a-4968-8776-655443322110",
            direct,
            &folder,
            &[],
        );
        chats.push((direct.to_owned(), Some(file)));
        // New chat that never ran: its id is only in the registry.
        let empty = "momo-pending-0123456789abcdef0123456789abcdef";
        chats.push((empty.to_owned(), None));
        // A provisional id whose CLI committed the named journal before the registry caught up.
        let pending = "momo-pending-fedcba9876543210fedcba9876543210";
        let confirmed = "5a4b3c2d-1e0f-4a9b-8c7d-6e5f4a3b2c1d";
        let promoted = write(
            claude,
            &cli_journal_id(claude, confirmed),
            confirmed,
            &folder,
            &[("previousPendingId", pending)],
        );
        chats.push((pending.to_owned(), Some(promoted)));
        // A stock chat of a bot that runs in an isolated omp account.
        let stock = profile
            .join("accounts/omp/acc_123/sessions/-bots-도우미")
            .join("2026-12-15_01a27200-0000-7000-8000-000000000009.jsonl");
        fs::create_dir_all(stock.parent().unwrap()).unwrap();
        fs::write(&stock, "{}").unwrap();
        let stock = stock.to_string_lossy().into_owned();
        // Refused: a journal of the listed id in another folder, and an id two bots list.
        let foreign = "foreign-folder-chat";
        let foreign_file = write(
            claude,
            &cli_journal_id(claude, foreign),
            foreign,
            &elsewhere,
            &[],
        );
        let shared = "momo-pending-11111111111111111111111111111111";
        let mut sessions: Vec<String> = chats.iter().map(|(id, _)| id.clone()).collect();
        sessions.extend([stock.clone(), foreign.into(), shared.into()]);
        fs::write(
            profile.join("bots.json"),
            json!([
                {"id":"helper","name":"도우미","folder":folder,"home":"/s/home.jsonl","sessions":sessions},
                {"id":"other","name":"Other","folder":elsewhere,"sessions":[shared]},
            ])
            .to_string(),
        )
        .unwrap();
        // Warm the paired computer's bot feed before the deletion. Bot-only rows
        // come from this registry even when there is no session list entry.
        let (port, control) = bot_control(profile, 77_712);
        let mut query = json!({"protocol":2,"action":"itemsFeed"});
        let before = control.items_query_from(&query).unwrap();
        assert_eq!(before["bots"][0]["sessions"], json!(sessions));
        query["since"] = before["version"].clone();
        let previous = INDEX.relock().replace(Binding {
            control_port: Some(port.id()),
            profile: Some(profile.into()),
            bots: Some(json!({"root":profile.join("bots"),"file":profile.join("bots.json")})),
            sessions_root: Some(profile.join("default/sessions")),
            stock_request: Some(|method, params| {
                assert_eq!(method, "sessions.delete");
                let file = Path::new(params["sessionPath"].as_str().unwrap());
                let root = Path::new(params["sessionsRoot"].as_str().unwrap());
                if !file.starts_with(root) {
                    return Err(invalid());
                }
                fs::remove_file(file).map_err(Fault::io)?;
                Ok(Value::Null)
            }),
            ..Default::default()
        });
        let delete =
            |path: &str| super::super::tests::worker_delete(profile, json!({"sessionPath":path}));
        let mut deleted = Vec::new();
        for (id, _) in &chats {
            deleted.push(delete(id).await);
        }
        let stock_deleted = delete(&stock).await;
        let mut refused = Vec::new();
        for path in [
            foreign,
            shared,
            "momo-pending-22222222222222222222222222222222",
            "../bots.json",
            "/etc/hosts",
            &format!(
                "{}/../outside.jsonl",
                profile.join("default/sessions").display()
            ),
        ] {
            refused.push((path.to_owned(), delete(path).await));
        }
        *INDEX.relock() = previous;
        for ((id, file), result) in chats.iter().zip(deleted) {
            result.unwrap_or_else(|error| panic!("{id}: {error:?}"));
            assert!(deleted::has(id, None), "{id} tombstoned");
            if let Some(file) = file {
                assert!(!file.exists(), "{id} journal removed");
            }
        }
        stock_deleted.unwrap();
        assert!(!Path::new(&stock).exists());
        for (path, result) in refused {
            assert_eq!(result.unwrap_err().code, "invalid_session_path", "{path}");
            assert!(!deleted::has(&path, None), "{path} kept");
        }
        assert!(foreign_file.exists());
        let after = control.items_query_from(&query).unwrap();
        port.close();
        assert_eq!(after["kind"], "seed");
        assert_eq!(after["bots"][0]["home"], "/s/home.jsonl");
        assert_eq!(after["bots"][0]["sessions"], json!([foreign, shared]));
        let reopened = journal::bots::Bots::new(Some(profile.join("bots.json")));
        assert_eq!(reopened.find("helper").unwrap().sessions, [foreign, shared]);
    }

    #[test]
    fn bot_delete_uses_the_owning_profiles_sessions_root_even_after_account_removal() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path();
        let root = profile.join("accounts/omp/acc_123/sessions");
        let file = root.join("-.momo-bots-스풋").join("2026-12-13.jsonl");
        let index = || Binding {
            sessions_root: Some(profile.join("default/sessions")),
            ..Default::default()
        };
        let resolve = |file: &Path| {
            stock_index(index(), Some(profile), file.to_str().unwrap())
                .map(|binding| binding.and_then(|index| index.sessions_root))
        };
        assert_eq!(resolve(&file).unwrap(), None);
        assert!(!root.exists());
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "{}").unwrap();
        assert_eq!(resolve(&file).unwrap().as_ref(), Some(&root));
        assert_eq!(
            resolve(&profile.join("elsewhere.jsonl")).unwrap(),
            index().sessions_root
        );
        assert!(resolve(&profile.join("accounts/omp/acc_123/sessions-evil/p/chat.jsonl")).is_err());
        #[cfg(unix)]
        {
            let other = profile.join("accounts/omp/acc_other");
            fs::create_dir(&other).unwrap();
            std::os::unix::fs::symlink(&root, other.join("sessions")).unwrap();
            assert!(resolve(&other.join("sessions/p/chat.jsonl")).is_err());
        }
    }

    #[test]
    fn bot_delete_accepts_long_windows_account_paths_without_losing_korean_names() {
        let path = format!(
            r"C:\Users\{}\AppData\Roaming\momo\accounts\omp\acc_123\sessions\-.momo-bots-스풋\2026-12-13.jsonl",
            "a".repeat(190)
        );
        assert!(path.encode_utf16().count() > 260);
        for input in [format!(r"\\?\{path}"), path.replace('\\', "/")] {
            assert_eq!(opening::local_file(&input, true).unwrap(), path);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn worker_delete_retries_sharing_violations_and_preserves_non_bot_errors() {
        let mut calls = 0;
        cleanup_stock_file(false, || {
            calls += 1;
            std::future::ready(if calls == 1 {
                Err(Fault::new("port_error", "sharing violation (os error 32)"))
            } else {
                Ok(())
            })
        })
        .await
        .unwrap();
        assert_eq!(calls, 2);
        assert_eq!(
            cleanup_stock_file(false, || std::future::ready(Err(invalid()))).await,
            Err(invalid())
        );
        let mut denied = 0;
        let error = cleanup_stock_file(true, || {
            denied += 1;
            std::future::ready(Err(Fault::new("io", "PermissionDenied")))
        })
        .await
        .unwrap_err();
        assert_eq!(denied, 4);
        assert_eq!(error.code, "bot_session_file");
        assert!(error.message.contains("PermissionDenied"));
    }

    #[tokio::test(start_paused = true)]
    async fn repeated_reconnects_share_one_question_and_none_is_lost() {
        let mut ask = Ask::begin("transfer-1").unwrap();
        assert!(Ask::begin("transfer-2").is_some());
        // The link came up twice while this question was still out: it asks once more, then ends.
        assert!(Ask::begin("transfer-1").is_none());
        assert!(Ask::begin("transfer-1").is_none());
        assert!(ask.again(false).await);
        assert!(!ask.again(false).await);
        // Ended, though not dropped yet: the next link starts its own, which the old one leaves alone.
        let mut next = Ask::begin("transfer-1").unwrap();
        drop(ask);
        assert!(Ask::begin("transfer-1").is_none());
        // A link that comes up cuts the minute of a retry short.
        let started = tokio::time::Instant::now();
        assert!(next.again(true).await);
        assert_eq!(started.elapsed(), Duration::ZERO);
        assert!(next.again(true).await);
        assert_eq!(started.elapsed(), Duration::from_secs(60));
    }

    #[test]
    fn native_delete_requires_a_unique_matching_backend_and_handle() {
        let valid = |provider: &str| {
            let backend = json!({"kind":"provider_cli","provider":provider});
            json!({"backend":backend,"resumeHandle":{"backend":backend,"nativeId":"session-1"}})
        };
        let codex = valid("codex");
        let claude = valid("claude_code");
        let missing = Value::Null;
        let check = |payload: &Value, holders: &[Value]| {
            resolve_owner("session-1", payload, holders.iter()).is_ok()
        };
        assert!(check(&codex, &[]));
        assert!(check(&missing, std::slice::from_ref(&codex)));
        assert!(!check(&missing, &[]));
        assert!(!check(&codex, std::slice::from_ref(&claude)));
        assert!(!check(&missing, &[codex.clone(), claude]));
        assert!(!check(&codex, &[json!({})]));
        let mut bad = codex;
        bad["resumeHandle"]["nativeId"] = json!("different");
        assert!(!check(&bad, &[]));
        bad["resumeHandle"]["nativeId"] = json!("session-1");
        bad["resumeHandle"]["backend"] = json!({"kind":"omp"});
        assert!(!check(&bad, &[]));
    }

    #[test]
    fn failed_mutation_releases_aliases_and_remote_claims_are_opaque() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.jsonl");
        fs::write(&path, []).unwrap();
        let path = path.to_str().unwrap();
        let alias = dir.path().join(".").join("test.jsonl");
        let alias = alias.to_str().unwrap();
        let local = Mutation::begin(path, None).unwrap();
        assert!(deleted::mutating(alias, None));
        assert!(Mutation::begin(alias, None).is_err());
        let _remote = Mutation::begin(path, Some("peer")).unwrap();
        assert!(!deleted::mutating(path, Some("other")));
        drop(local);
        assert!(!deleted::mutating(path, None));
        assert!(deleted::mutating(path, Some("peer")));
    }

    #[test]
    fn transfer_contains_only_the_journal_plain_artifacts_and_distinct_present_blobs() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("sessions");
        let blobs = dir.path().join("blobs");
        let file = root.join("sample.jsonl");
        let artifact = root.join("sample/nested");
        fs::create_dir_all(&artifact).unwrap();
        fs::create_dir_all(&blobs).unwrap();
        fs::write(artifact.join("empty"), []).unwrap();
        let hash = "ab".repeat(32);
        let reference = format!("blob:sha256:{hash}");
        fs::write(
            &file,
            format!("{reference}\n{reference} blob:sha256:{}", "d".repeat(64)),
        )
        .unwrap();
        fs::write(blobs.join(&hash), b"blob").unwrap();
        fs::write(blobs.join("1".repeat(64)), b"unused").unwrap();
        let outside = dir.path().join("outside.jsonl");
        fs::write(&outside, b"private").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, artifact.join("link")).unwrap();
        let parts = manifest(&root, &file, &blobs).unwrap();
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0].rel, "session.jsonl");
        assert_eq!(parts[1].rel, "artifacts/nested/empty");
        assert_eq!(parts[1].size, 0);
        assert_eq!(parts[2].rel, format!("blobs/{hash}"));
        assert_eq!(parts[2].size, 4);
        assert!(manifest(&root, &outside, &blobs).is_err());
    }
}
