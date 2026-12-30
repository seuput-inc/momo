//! Resolve a filesystem request against the calling window's shown tab, once.
//! No page supplies a host, an owner id, the formatter environment or a dialog target.
mod notebook;
mod os_thumbnail;
mod peer;
pub(crate) mod video;
pub(super) use notebook::request as notebook;
pub(crate) use peer::PeerMedia;
pub(crate) use peer::read as read_peer;
pub(crate) use peer::serve as serve_peer;

use super::{Handled, HandledBin, IpcContext, shell, shell_request};
use crate::fs::{
    self as files,
    workspace::{self, Read},
};
use crate::server::{Fault, Scope};
use momo_base::relock::Relock;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Component, Path};
use std::sync::{LazyLock, Mutex};

/// The copies "Save a copy" wrote on this computer: only these are revealed for `fs:reveal-copy` (its toast's "Reveal
/// in Finder", whatever tab is in front).
static SAVED_COPIES: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);

/// What a write that landed took away from where it was (main's `fsChangeGone`): the entries a move (or its undo, or
/// the answer `moveResult` found) moved, the renamed or trashed one; none for a new entry. `None` for a write that
/// changed no entries (a refusal, a lost answer, a file's new contents).
pub(crate) fn change_gone(mutation: &Value, result: &Value) -> Option<Value> {
    if result["ok"] != true || result["uncertain"] == true {
        return None;
    }
    match mutation["op"].as_str()? {
        "write" => None,
        "rename" | "trash" => Some(json!([mutation["path"]])),
        "createFile" | "createFolder" => Some(json!([])),
        _ => Some(Value::Array(
            result["moves"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|m| !m["to"].is_null() && m["to"] != m["path"])
                .map(|m| m["path"].clone())
                .collect(),
        )),
    }
}

/// Tells every page what a landed write under `cwd` took away.
fn tell_changed(
    cwd: &str,
    device: Option<&str>,
    mutation: &Value,
    result: &Value,
    origin: Option<String>,
) {
    let Some(gone) = change_gone(mutation, result) else {
        return;
    };
    let mut event = json!({"cwd": cwd, "gone": gone});
    if let Some(device) = device {
        event["device"] = device.into();
    }
    if let Some(origin) = origin {
        event["origin"] = origin.into();
    }
    crate::pages::broadcast("fs:changed", event);
}

/// The files of the bot groups' posts, whatever tab the window shows (`ROOM_FILES_TAB` in `src/shared/ipc-types.ts`).
/// Only [`locate`] knows it, so nothing but a read of one file finds them; to everything else it is no workspace.
pub(crate) const ROOMS_TAB: &str = "~rooms";
/// The same of the groups a paired computer keeps, with its device id after it. A name of its own on the page only: to
/// that computer it is its [`ROOMS_TAB`].
const HOST_ROOMS_TAB: &str = "~rooms:";

/// The files a bot names in what it writes, on the computer the bot is on (`botFilesTab` in `src/shared/ipc-types.ts`):
/// `~bots:<device>:<bot>`, with no device for a bot of this computer, which is also its name to its own computer. Read
/// one by one as in a chat in the bot's folder, whatever tab the window shows.
const BOTS_TAB: &str = "~bots:";

/// The computer (none: this one) and the bot `tab` names, when it names a bot's files.
fn bots_tab(tab: &str) -> Option<(Option<&str>, &str)> {
    let (device, bot) = tab.strip_prefix(BOTS_TAB)?.split_once(':')?;
    (!bot.is_empty()).then(|| (Some(device).filter(|device| !device.is_empty()), bot))
}

/// The bot of this computer whose files the paired computer's tab `rtab` names. Never one of a third computer.
pub(crate) fn served_bot(rtab: &str) -> Option<&str> {
    bots_tab(rtab)
        .filter(|(device, _)| device.is_none())
        .map(|(_, bot)| bot)
}

/// Whether `tab` names files alone, the groups' or a bot's, here or on a paired computer: they are read one by one,
/// and to everything else it is no workspace.
fn files_tab(tab: &str) -> bool {
    tab == ROOMS_TAB || tab.starts_with(HOST_ROOMS_TAB) || tab.starts_with(BOTS_TAB)
}

/// The paired computer whose groups' files `tab` names, for a caller that may read files at all.
fn rooms_host(ctx: &IpcContext, tab: Option<&str>) -> Option<Workspace> {
    let device = tab?.strip_prefix(HOST_ROOMS_TAB)?;
    window_of(ctx).filter(|_| !device.is_empty())?;
    Some(Workspace::Remote {
        device: device.to_owned(),
        tab_id: ROOMS_TAB.to_owned(),
    })
}

pub(crate) enum Workspace {
    Local(Option<String>),
    Remote { device: String, tab_id: String },
}

/// The window whose tabs the caller may name.
fn window_of(ctx: &IpcContext) -> Option<i64> {
    // A paired connection cannot select a native window.
    // A main-delegated caller explicitly routed to a window can still use its workspace.
    ctx.caller.window.filter(|win| {
        *win != 0
            && (*win < 0 || ctx.caller.conn_id.is_none() || ctx.caller.native_window == Some(false))
    })
}

/// The workspace the file `request.path` of the tab `request.tabId` is read in. A group's file is only ever one that
/// really lies in the groups' folder, named relative to it (`workspace::confined`): `request.path` is its real path
/// from here on. A file attached and not posted yet is still the caller's own upload ([`own_upload`]). The inner error
/// is the answer to a path that is neither.
async fn locate(ctx: &IpcContext, request: &mut Value) -> Result<Result<Workspace, Fault>, Fault> {
    let tab = request["tabId"].as_str();
    if let Some(host) = rooms_host(ctx, tab) {
        return Ok(Ok(host));
    }
    if let Some((device, bot)) = tab.and_then(bots_tab) {
        return Ok(bot_files(ctx, device, bot));
    }
    if tab != Some(ROOMS_TAB) {
        return workspace(ctx, tab).await.map(Ok);
    }
    if window_of(ctx).is_none() {
        return Ok(Err(workspace::no_workspace()));
    }
    room_file(ctx, request).await
}

/// Where the files `bot` names are read, for a caller that may read files at all: its folder here, or its computer.
fn bot_files(ctx: &IpcContext, device: Option<&str>, bot: &str) -> Result<Workspace, Fault> {
    window_of(ctx).ok_or_else(workspace::no_workspace)?;
    if let Some(device) = device {
        return Ok(Workspace::Remote {
            device: device.to_owned(),
            tab_id: format!("{BOTS_TAB}:{bot}"),
        });
    }
    let folder = crate::hub::desktop::bots::folder(bot, None);
    folder
        .map(|folder| Workspace::Local(Some(folder)))
        .ok_or_else(workspace::no_workspace)
}

/// The file `request.path` of a group of this computer, or the caller's own upload ([`locate`]).
async fn room_file(
    ctx: &IpcContext,
    request: &mut Value,
) -> Result<Result<Workspace, Fault>, Fault> {
    let Some(profile) = &ctx.user_data else {
        return Ok(Err(workspace::no_workspace()));
    };
    let root = profile.join(crate::agentctl::journal::rooms::FILES_FOLDER);
    if let Some(folder) = own_upload(ctx, profile, &request["path"]).await {
        return Ok(Ok(Workspace::Local(Some(folder))));
    }
    let path = request["path"].take();
    let found = crate::server::on_pool(
        move || workspace::confined(&root.to_string_lossy(), &path),
        "Finding a group's file panicked",
    )
    .await?;
    Ok(found.map(|(root, file)| {
        request["path"] = file.into();
        Workspace::Local(Some(root))
    }))
}

/// A paired computer reads a file of this computer's groups, or sends one for a post in them (its [`ROOMS_TAB`]). The
/// path goes through the same check as a page's; nothing lists, searches or changes them.
pub(crate) async fn serve_rooms(
    method: &str,
    mut params: Value,
    link: u64,
    caller: &IpcContext,
    events: crate::server::Events,
) -> Result<Value, Fault> {
    let root = if method.starts_with("host.files.") {
        None
    } else if reads_one(method) {
        match room_file(caller, &mut params).await? {
            Ok(Workspace::Local(root)) => root,
            Ok(Workspace::Remote { .. }) => return Err(workspace::no_workspace()),
            Err(fault) => return Ok(room_refusal(method, fault)),
        }
    } else {
        return Err(workspace::no_workspace());
    };
    serve_peer(method, root, params, link, caller, events).await
}

/// A paired computer reads a file the bot `bot` of this computer names, as it would in a tab of the bot's chat. Only the
/// computers the bot takes messages from, and nothing lists, searches, changes or sends a file through it.
pub(crate) async fn serve_bot(
    bot: &str,
    method: &str,
    params: Value,
    link: u64,
    caller: &IpcContext,
    events: crate::server::Events,
) -> Result<Value, Fault> {
    let device = caller.caller.device_id.as_deref();
    let folder = device
        .filter(|_| reads_one(method))
        .and_then(|device| crate::hub::desktop::bots::folder(bot, Some(device)))
        .ok_or_else(workspace::no_workspace)?;
    serve_peer(method, Some(folder), params, link, caller, events).await
}

/// Whether the paired computer's request `method` reads one file.
fn reads_one(method: &str) -> bool {
    [
        workspace::READ_IMAGE,
        workspace::FILE_PREVIEW,
        "host.fs.readBinary",
        "host.fs.readRange",
        Read::Stat.method(),
        Read::Text.method(),
    ]
    .contains(&method)
}

/// The answer of the read `method` to a path that is no file of a group.
fn room_refusal(method: &str, fault: Fault) -> Value {
    match method {
        workspace::FILE_PREVIEW => workspace::preview_failure(fault),
        workspace::READ_IMAGE => Read::Image.failure(fault),
        "host.fs.readBinary" | "host.fs.readRange" => {
            let mut refused = Read::Binary.failure(fault);
            refused["data"] = json!("");
            refused
        }
        _ if method == Read::Stat.method() => Read::Stat.failure(fault),
        _ => Read::Text.failure(fault),
    }
}

/// The folder of the upload `path` names, when it is a finished one of the device that asks, which its connection says
/// and never the page: spelled as the store gave it, with no link on the way from the store.
async fn own_upload(ctx: &IpcContext, profile: &Path, path: &Value) -> Option<String> {
    use crate::web::uploads;
    let device = match &ctx.caller.device_id {
        Some(device) => device.as_str(),
        None if ctx.caller.is_desktop_origin() => uploads::LOCAL_DEVICE,
        None => return None,
    };
    let path = path.as_str()?;
    let file = Path::new(path);
    let plain = |part| !matches!(part, Component::ParentDir | Component::CurDir);
    if !file.is_absolute() || !file.components().all(plain) {
        return None;
    }
    if !uploads::open(profile).holds(device, path).await {
        return None;
    }
    // `holds` looked at the file and its own folder; above them are the device's and the store.
    for folder in file.ancestors().skip(1).take(3) {
        let info = tokio::fs::symlink_metadata(folder).await.ok()?;
        if files::disk::linked(&info) {
            return None;
        }
    }
    Some(file.parent()?.to_string_lossy().into_owned())
}

pub(super) async fn workspace(ctx: &IpcContext, tab: Option<&str>) -> Result<Workspace, Fault> {
    let Some(win) = window_of(ctx).filter(|_| !tab.is_some_and(files_tab)) else {
        return Ok(Workspace::Local(None));
    };
    if tab == Some("~scratch") {
        let notes = ctx
            .user_data
            .as_ref()
            .ok_or_else(workspace::no_workspace)?
            .join("notes");
        return crate::server::on_pool(
            move || {
                momo_base::disk::tree::make_dirs(&notes, 0o700)?;
                Ok(Workspace::Local(Some(notes.to_string_lossy().into_owned())))
            },
            "Creating the notes folder panicked",
        )
        .await?;
    }
    crate::pool::ipc_workspace(win, tab.map(str::to_owned)).await
}

async fn path_action(
    ctx: IpcContext,
    args: Vec<Value>,
    open: bool,
) -> Result<Option<Value>, Fault> {
    let mut args = args.into_iter();
    let mut request = json!({"path":args.next(),"tabId":args.next()});
    let tab = request["tabId"].as_str();
    let marked = tab == Some("~this-computer");
    let this_computer = marked
        && ctx.caller.window.is_some_and(|win| win > 0)
        && ctx.caller.conn_id.is_none()
        && ctx.caller.device_id.is_none()
        && ctx.caller.native_window != Some(false);
    let root = if this_computer {
        None
    } else {
        if marked {
            request["tabId"].take();
        }
        match locate(&ctx, &mut request).await? {
            Err(fault) => return Ok(Some(workspace::failure(fault))),
            Ok(Workspace::Remote { .. }) => {
                return Ok(Some(
                    json!({"ok":false,"code":"remote_path_native","error":"The file is on another device"}),
                ));
            }
            Ok(Workspace::Local(root)) => root,
        }
    };
    let target = request["path"].take();
    let checked = crate::server::on_pool(
        move || {
            let file = workspace::existing_path(root.as_deref(), &target, this_computer)?;
            let launcher = open && files::is_launcher(std::path::Path::new(&file), cfg!(windows));
            Ok((file, launcher))
        },
        "Checking the shell path panicked",
    )
    .await?;
    let (file, launcher) = match checked {
        Ok(found) => found,
        Err(fault) => return Ok(Some(workspace::failure(fault))),
    };
    let path = std::path::Path::new(&file);
    let scope = Scope::detached();
    if !open || launcher || !shell::open_path(&scope, path).await?.is_empty() {
        shell::reveal_path(&scope, path).await?;
    }
    Ok(Some(json!({"ok":true})))
}

pub(super) fn open_path(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(path_action(ctx, args, true))
}
pub(super) fn reveal_path(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(path_action(ctx, args, false))
}

fn payload(args: Vec<Value>) -> Value {
    args.into_iter().next().unwrap_or_default()
}

/// Use only the host and folder of the tab the calling window shows. The page supplies neither.
async fn peer_file_call(
    ctx: &IpcContext,
    device: &str,
    tab: &str,
    method: &str,
    params: Value,
    mut failure: Value,
) -> Result<(Value, Option<String>), Fault> {
    let Some(peer) = peer::Peer::resolve(ctx, device, tab).await? else {
        return Ok((failure, None));
    };
    let result = peer
        .call(method, params, None)
        .await
        .unwrap_or_else(|error| {
            let shape = failure.as_object_mut().expect("file failure is an object");
            shape.remove("code");
            shape.extend(error.as_object().expect("host error is an object").clone());
            if method == "fs.mutate"
                && matches!(
                    error["code"].as_str(),
                    Some("remote_offline" | "remote_timeout")
                )
            {
                failure["uncertain"] = true.into();
            }
            failure
        });
    Ok((result, Some(peer.cwd)))
}

async fn read_file(ctx: IpcContext, args: Vec<Value>, op: Read) -> crate::ipc::BinOutcome {
    let mut p = payload(args);
    // Keep ranges on the existing workspace-only binary channel. Each part rechecks
    // the caller's tab and fits a host.fs.readRange frame, even on the local path.
    let op = if let (Read::Binary, Some(range)) = (op, p.get("modelRange")) {
        let max = if ctx.caller.window.is_some_and(|id| id < 0) {
            64
        } else {
            256
        } * 1024
            * 1024;
        let invalid = || Fault::invalid_params("Invalid model range");
        let length = range["length"]
            .as_u64()
            .filter(|n| (1..=peer::PART as u64).contains(n))
            .ok_or_else(invalid)?;
        let offset = range["offset"]
            .as_u64()
            .filter(|n| *n <= max - length)
            .ok_or_else(invalid)?;
        let model = range.get("model").cloned();
        // The model a texture or buffer belongs to: the file must really be in its folder.
        p.as_object_mut().and_then(|fields| fields.remove("beside"));
        if let Some(model) = model {
            p["beside"] = model;
        }
        Read::Range { offset, length }
    } else {
        op
    };
    let refused = |fault| {
        let bytes = matches!(op, Read::Binary | Read::Range { .. }).then(Vec::new);
        Ok((Some(op.failure(fault)), bytes))
    };
    let located = match locate(&ctx, &mut p).await? {
        // The groups' and the bots' files are shown one by one with their posts, never listed.
        Ok(_) if matches!(op, Read::List) && p["tabId"].as_str().is_some_and(files_tab) => {
            return refused(workspace::no_workspace());
        }
        Ok(located) => located,
        Err(fault) => return refused(fault),
    };
    let (value, bytes) = match located {
        Workspace::Remote { device, tab_id } => {
            let mut failure = op.failure(Fault::new("unknown_tab", "Tab not found"));
            if matches!(op, Read::Binary | Read::Range { .. }) {
                failure.as_object_mut().unwrap().remove("data");
            }
            let fields: &[&str] = match op {
                Read::List => &["path", "maxDepth", "maxEntries", "filters"],
                Read::Text | Read::Binary => &["path", "maxBytes"],
                Read::Image => &["path", "shown"],
                Read::Range { .. } => &["path", "beside"],
                Read::Stat => &["path"],
            };
            let mut request = Value::Object(
                fields
                    .iter()
                    .filter_map(|&key| p.get(key).map(|v| (key.to_owned(), v.clone())))
                    .collect(),
            );
            if let Read::Range { offset, length } = op {
                request["offset"] = offset.into();
                request["length"] = length.into();
            } else if !matches!(op, Read::Binary | Read::Image) {
                let (result, _) =
                    peer_file_call(&ctx, &device, &tab_id, op.method(), request, failure).await?;
                return Ok((Some(result), None));
            }
            return peer::read(&ctx, &device, &tab_id, op, request, failure).await;
        }
        // A restored phone page can still name a detached peer tab. An absolute
        // image or model path would otherwise resolve on this computer without a workspace.
        Workspace::Local(None)
            if matches!(op, Read::Image | Read::Range { .. }) && p["tabId"].is_string() =>
        {
            (
                op.failure(Fault::new("unknown_tab", "Tab not found")),
                matches!(op, Read::Range { .. }).then(Vec::new),
            )
        }
        Workspace::Local(root) => {
            let locale = if matches!(op, Read::List) {
                CONFIG.relock().list_locale.clone()
            } else {
                String::new()
            };
            op.local(root, ctx.user_data, p, locale).await
        }
    };
    Ok((Some(value), bytes))
}
fn read_json(ctx: IpcContext, args: Vec<Value>, op: Read) -> Handled {
    Box::pin(async move { Ok(read_file(ctx, args, op).await?.0) })
}

pub(super) fn list(ctx: IpcContext, args: Vec<Value>) -> Handled {
    read_json(ctx, args, Read::List)
}
pub(super) fn read(ctx: IpcContext, args: Vec<Value>) -> Handled {
    read_json(ctx, args, Read::Text)
}
pub(super) fn stat(ctx: IpcContext, args: Vec<Value>) -> Handled {
    read_json(ctx, args, Read::Stat)
}
pub(super) fn read_image(ctx: IpcContext, args: Vec<Value>) -> Handled {
    read_json(ctx, args, Read::Image)
}

/// `fs:file-preview`: the attachment card of a file the tab names, read where the file is (this computer, or the
/// paired host the tab runs on), never the file's bytes.
pub(super) fn file_preview(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let mut p = payload(args);
        let located = match locate(&ctx, &mut p).await? {
            Ok(located) => located,
            Err(fault) => return Ok(Some(workspace::preview_failure(fault))),
        };
        let answer = match located {
            Workspace::Remote { device, tab_id } => {
                peer::preview(&ctx, &device, &tab_id, &p["path"]).await?
            }
            // As for a reply's picture: a restored phone page can still name a detached peer tab, whose absolute
            // path would otherwise be read on this computer.
            Workspace::Local(None) if p["tabId"].is_string() => {
                workspace::preview_failure(Fault::new("unknown_tab", "Tab not found"))
            }
            Workspace::Local(root) => {
                let preview = workspace::file_preview(root, json!({"path":p["path"]})).await;
                drawn(preview, ctx.user_data.as_deref()).await
            }
        };
        Ok(Some(answer))
    })
}

/// The card, with the computer's own thumbnail (`os_thumbnail.rs`: Quick Look on macOS, the shell's thumbnail
/// handlers on Windows) when the file carried no picture; without one the card shows the file's text, or a chip.
///
/// A picture the computer drew is kept on disk, so a card shown again, also after a restart, starts no thumbnailer.
async fn drawn(preview: workspace::FilePreview, user_data: Option<&std::path::Path>) -> Value {
    use files::media_cache::{MediaCache, Source};
    const MADE: &str = "poster";
    let workspace::FilePreview {
        mut answer,
        os_thumbnail: unpictured,
    } = preview;
    let Some(path) = unpictured else {
        return answer;
    };
    let source = Source {
        path: &path,
        size: answer["size"].as_u64().unwrap_or(0),
        mtime_ms: answer["mtimeMs"].as_f64().unwrap_or(0.0),
    };
    let cache = user_data.map(MediaCache::new);
    let kept = cache
        .as_ref()
        .and_then(|cache| String::from_utf8(cache.get(source, MADE)?).ok())
        .filter(|url| url.starts_with("data:image/"));
    let made = kept.is_none();
    let url = match kept {
        Some(url) => Some(url),
        None => match os_thumbnail::url(&path, &answer).await {
            Some(url) => Some(url),
            None => video::poster(&path, &answer)
                .await
                .and_then(|frame| files::preview::os_thumbnail_picture(&frame)),
        },
    };
    if let Some(url) = url {
        if let Some(cache) = cache.filter(|_| made) {
            cache.put(source, MADE, url.as_bytes());
        }
        answer["thumbnailDataUrl"] = url.into();
    }
    answer
}

pub(super) fn read_binary(ctx: IpcContext, args: Vec<Value>, _: Option<Vec<u8>>) -> HandledBin {
    Box::pin(read_file(ctx, args, Read::Binary))
}

pub(super) fn format(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let mut p = payload(args);
        let ws = workspace(&ctx, p["tabId"].as_str()).await?;
        let request = p.get_mut("request").map(Value::take).unwrap_or_default();
        match ws {
            Workspace::Local(root) => format_in(root, request, &ctx).await.map(Some),
            Workspace::Remote { device, tab_id } => {
                let missing = json!({"ok":false,"code":"no_workspace","error":"Tab not found"});
                let params = json!({"request":request});
                let call =
                    peer_file_call(&ctx, &device, &tab_id, "host.fs.format", params, missing);
                let mut result = call.await?.0;
                // A host from before this request formats its own tabs only.
                if result["code"] == "unsupported" {
                    result["code"] = "remote".into();
                }
                Ok(Some(result))
            }
        }
    })
}

pub(super) fn mutate(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let mut p = payload(args);
        let ws = workspace(&ctx, p["tabId"].as_str()).await?;
        let mutation = p.get_mut("mutation").map(Value::take).unwrap_or_default();
        let origin = p.get("origin").and_then(Value::as_str).map(str::to_owned);
        let root = match ws {
            Workspace::Remote { device, tab_id } => {
                let missing = json!({"ok":false,"code":"unknown_tab","error":"Tab not found"});
                let (result, cwd) = peer_file_call(
                    &ctx,
                    &device,
                    &tab_id,
                    "fs.mutate",
                    json!({"mutation":mutation}),
                    missing,
                )
                .await?;
                if let Some(cwd) = cwd.filter(|s| !s.is_empty()) {
                    tell_changed(&cwd, Some(&device), &mutation, &result, origin);
                }
                return Ok(Some(result));
            }
            Workspace::Local(Some(root)) if !root.is_empty() => root,
            _ => return Ok(Some(workspace::failure(workspace::no_workspace()))),
        };
        edit(root, mutation, origin).await.map(Some)
    })
}

/// The project's own formatter on the computer that holds it, once allowed there (`formatter-trust.json`).
async fn format_in(root: Option<String>, request: Value, ctx: &IpcContext) -> Result<Value, Fault> {
    let store = ctx
        .user_data
        .as_ref()
        .ok_or_else(workspace::no_workspace)?
        .join("formatter-trust.json");
    let env = CONFIG.relock().format_env.clone();
    Ok(files::workspace_format(root, request, store, env).await)
}

async fn edit(root: String, mutation: Value, origin: Option<String>) -> Result<Value, Fault> {
    let mut result = workspace::edit(root.clone(), mutation.clone()).await;
    if let Some(path) = result.as_object_mut().and_then(|o| o.remove("trashPath"))
        && let Err(fault) = shell_request::<Value>("shell.trashItem", &json!({"path":path})).await
    {
        return Ok(json!({"ok":false,"error":fault.message}));
    }
    tell_changed(&root, None, &mutation, &result, origin);
    Ok(result)
}

fn desktop_stock() -> Result<(&'static str, crate::server::Events), Fault> {
    crate::stock::desktop()
        .ok_or_else(|| Fault::new("fs_unavailable", "The desktop stock host is not connected"))
}

/// Match the paired host's searchPattern and JS string lengths. The stock worker checks the
/// resulting JavaScript regexp before invoking pi-natives, in the same request.
fn search_params(request: &Value) -> Option<Value> {
    let query = request["query"].as_str()?;
    let glob = request["glob"].as_str()?;
    let regex = request["regex"].as_bool()?;
    if query.is_empty() || query.encode_utf16().count() > 1000 || glob.encode_utf16().count() > 200
    {
        return None;
    }
    let mut pattern = String::with_capacity(query.len());
    for ch in query.chars() {
        if !regex && r".*+?^${}()|[]\".contains(ch) {
            pattern.push('\\');
        }
        pattern.push(ch);
    }
    if request["wholeWord"].as_bool()? {
        pattern = format!(r"\b(?:{pattern})\b");
    }
    let mut params = json!({"pattern":pattern, "matchCase":request["matchCase"].as_bool()?});
    let glob = files::order::js_trim(glob);
    if !glob.is_empty() {
        params["glob"] = glob.into();
    }
    Some(params)
}

pub(super) fn search(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let p = payload(args);
        let root = match workspace(&ctx, p["tabId"].as_str()).await? {
            Workspace::Remote { device, tab_id } => {
                let missing = json!({"ok":false,"error":"Tab not found","code":"unknown_tab","matches":[],"files":0,"limited":false});
                let (result, _) = peer_file_call(
                    &ctx,
                    &device,
                    &tab_id,
                    "fs.search",
                    json!({"request":p["request"]}),
                    missing,
                )
                .await?;
                return Ok(Some(result));
            }
            Workspace::Local(root) => root,
        };
        search_workspace(root, &p["request"]).await
    })
}

async fn search_workspace(root: Option<String>, request: &Value) -> Result<Option<Value>, Fault> {
    let Some(root) = root.filter(|s| !s.is_empty()) else {
        return Ok(Some(
            json!({"ok":false,"code":"no_workspace","error":"No workspace","files":0,"matches":[],"limited":false}),
        ));
    };
    let Some(mut params) = search_params(request) else {
        return Ok(Some(
            json!({"ok":false,"code":"invalid_path","error":"Invalid search","files":0,"matches":[],"limited":false}),
        ));
    };
    let (host, events) = desktop_stock()?;
    params["root"] = root.into();
    match crate::stock::request_in_process(
        &events,
        host,
        "search.text",
        &params,
        std::time::Duration::from_secs(30),
    )
    .await
    {
        Ok(result) if result["invalidRegex"].is_string() => Ok(Some(
            json!({"ok":false,"code":"invalid_regex","error":result["invalidRegex"],"files":0,"matches":[],"limited":false}),
        )),
        Ok(mut result) => {
            result["ok"] = true.into();
            Ok(Some(result))
        }
        Err(fault) => Ok(Some(
            json!({"ok":false,"files":0,"matches":[],"limited":false,"error":fault.message}),
        )),
    }
}

/// Convert the attachment through the installed omp worker, the same image path used for a phone photo.
pub(super) fn image_to_model(_: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let image = args.first().unwrap_or(&Value::Null);
        let (Some(data), Some(mime)) = (image["data"].as_str(), image["mimeType"].as_str()) else {
            return Err(Fault::new("invalid_path", "No picture to convert").marked());
        };
        to_model(data, mime).await.map(Some)
    })
}

/// A picture in a format models do not take (a phone's HEIC), as one they do: `{type, data, mimeType}`.
pub(crate) async fn to_model(data: &str, mime: &str) -> Result<Value, Fault> {
    let (host, events) = desktop_stock()?;
    crate::stock::request_in_process(
        &events,
        host,
        "image.toModel",
        &json!({"type":"image", "data":data, "mimeType":mime}),
        std::time::Duration::from_secs(30),
    )
    .await
    .map_err(|fault| {
        if fault.code.starts_with("stock_") {
            Fault::new("port_error", fault.message)
        } else {
            fault
        }
    })
}

/// A URL belongs to the asking window. Its close and the registration run on the pool thread.
pub(super) fn media_stream(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let mut p = payload(args);
        let located = match locate(&ctx, &mut p).await? {
            Ok(located) => located,
            Err(fault) => return Ok(Some(workspace::failure(fault))),
        };
        let root = match located {
            // As in `read_file`: a detached tab may have been a paired computer's, whose absolute path is not ours.
            Workspace::Local(None) if p["tabId"].is_string() => {
                return Ok(Some(workspace::failure(Fault::new(
                    "unknown_tab",
                    "Tab not found",
                ))));
            }
            Workspace::Local(root) => root,
            Workspace::Remote { device, tab_id } => {
                return peer::media_stream(&ctx, &device, &tab_id, &p["path"])
                    .await
                    .map(Some);
            }
        };
        let result = workspace::resolve_media(root, p["path"].clone()).await;
        if result["ok"] != true {
            return Ok(Some(result));
        }
        let owner = files::media::owner(&ctx);
        crate::pool::register_media(owner, move || files::media::register(result, owner))
            .await
            .map(Some)
    })
}

/// `fs:media-release`: the page is done with an address; a paired host's parts kept for it go too.
pub(super) fn media_release(ctx: IpcContext, args: Vec<Value>) -> Handled {
    files::media::release(args.first(), files::media::owner(&ctx));
    peer::media_released();
    Box::pin(async { Ok(None) })
}

pub(crate) fn window_closed(win: i64) {
    super::bot_folders::window_closed(win);
    notebook::window_closed(win);
    peer::window_closed(win);
}

pub(crate) fn tab_released(tab: &str) {
    super::bot_folders::tab_released(tab);
    notebook::tab_released(tab);
}

/// The process's ICU locale and spawn overrides are supplied at attachment, never by the page.
/// The core reads its live spawn PATH and login shell environment at each format.
#[derive(Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Config {
    list_locale: String,
    format_env: BTreeMap<String, String>,
}
static CONFIG: LazyLock<Mutex<Config>> = LazyLock::new(Mutex::default);

pub(super) fn register(registry: &mut crate::server::Registry) {
    peer::register(registry);
    registry.add("fs.configure", |call| {
        let configured = call.params().map(|config| *CONFIG.relock() = config);
        Box::pin(async move { crate::server::Reply::json(&configured?) })
    });
}

async fn save_destination(wc: i64, name: &str) -> Result<Option<String>, Fault> {
    let chosen: Option<String> =
        shell_request("fs.saveDestination", &json!({"wc":wc,"defaultPath":name})).await?;
    Ok(chosen.filter(|s| !s.is_empty()))
}

/// A paired host can use the other platform's separators.
fn copy_name(path: &str) -> &str {
    path.rsplit(['/', '\\'])
        .find(|s| !s.is_empty())
        .unwrap_or("file")
}

/// Check the source before asking the person for a destination. Only the dialog needs a live native window.
async fn save_local(wc: i64, root: Option<String>, path: Value) -> Result<Value, Fault> {
    let source = crate::server::on_pool(
        move || {
            let source = workspace::read_path(root.as_deref(), &path)?;
            if !files::disk::stat(&source)
                .map_err(|e| e.fault(files::error::Codes::Fs))?
                .is_file()
            {
                return Err(Fault::new("not_a_file", "Not a file"));
            }
            Ok(source)
        },
        "Checking the source file panicked",
    )
    .await??;
    let name = copy_name(&source);
    let Some(dest) = save_destination(wc, name).await? else {
        return Ok(json!({"ok":false,"cancelled":true}));
    };
    crate::server::on_pool(
        move || {
            files::save_copy::save_file(&source, &dest)?;
            Ok(json!({"ok":true,"savedTo":dest}))
        },
        "Saving a local copy panicked",
    )
    .await?
}

/// A paired page downloads a local file as bytes. A paired host can stream parts from an older version.
pub(super) fn save_copy(ctx: IpcContext, args: Vec<Value>, _: Option<Vec<u8>>) -> HandledBin {
    Box::pin(async move {
        let mut p = payload(args);
        let located = match locate(&ctx, &mut p).await? {
            Ok(located) => located,
            Err(fault) => return Ok((Some(workspace::failure(fault)), None)),
        };
        let Some(path) = p["path"].as_str().filter(|s| !s.is_empty()) else {
            return Ok((
                Some(json!({"ok":false,"code":"invalid_path","error":"Invalid path"})),
                None,
            ));
        };
        let window = super::local_read_window(&ctx);
        let (value, bin) = match located {
            Workspace::Local(root) if window.is_some_and(|win| win < 0) => {
                let (value, bin) = Read::Binary
                    .local(root, None, json!({"path":path}), String::new())
                    .await;
                return Ok((Some(value), bin));
            }
            Workspace::Local(root) if let Some(wc) = window => {
                let value = save_local(wc, root, json!(path))
                    .await
                    .unwrap_or_else(workspace::failure);
                (Some(value), None)
            }
            Workspace::Local(_) => (
                Some(
                    json!({"ok":false,"error":"Only an Momo window on this computer can save a file"}),
                ),
                None,
            ),
            Workspace::Remote { device, tab_id } => {
                peer::save(&ctx, &device, &tab_id, path).await?
            }
        };
        if let Some(saved) = value
            .as_ref()
            .filter(|v| v["ok"] == true)
            .and_then(|v| v["savedTo"].as_str())
        {
            SAVED_COPIES.relock().insert(saved.to_owned());
        }
        Ok((value, bin))
    })
}

/// The channel carries one byte array. A malformed reference must never attach the rest of the frame.
fn attachment(data: &Value, mut bytes: Vec<u8>) -> Option<Vec<u8>> {
    let [offset, len] = data["$binRef"].as_array()?.as_slice() else {
        return None;
    };
    let offset = usize::try_from(offset.as_u64()?).ok()?;
    let len = usize::try_from(len.as_u64()?).ok()?;
    let end = offset.checked_add(len)?;
    if end > bytes.len() {
        return None;
    }
    bytes.truncate(end);
    bytes.drain(..offset);
    Some(bytes)
}

/// A phone's upload a call took over, until the call that names it (`upload_to_host`) reads it: `hub/desktop/page.rs`
/// lands it and passes this name, which no page can guess.
static CLAIMS: LazyLock<Mutex<HashMap<String, crate::web::uploads::Claimed>>> =
    LazyLock::new(Mutex::default);

pub(crate) fn claim_upload(claimed: crate::web::uploads::Claimed) -> Claim {
    let name = crate::web::uploads::uuid();
    CLAIMS.relock().insert(name.clone(), claimed);
    Claim(name)
}

#[cfg(test)]
pub(crate) fn claimed(name: &str) -> bool {
    CLAIMS.relock().contains_key(name)
}

/// A claim named to a call. One the call did not take, for any reason, goes with this.
pub(crate) struct Claim(String);

impl Claim {
    pub(crate) fn name(&self) -> &str {
        &self.0
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        let claimed = CLAIMS.relock().remove(&self.0);
        drop(claimed);
    }
}

/// A file attached here goes to the store on the computer the tab runs on. `data` carries it whole, or one part of it
/// in order when `part` names one, so a file of any size crosses in frames of a few megabytes.
pub(super) fn upload_to_host(
    ctx: IpcContext,
    args: Vec<Value>,
    bin: Option<Vec<u8>>,
) -> HandledBin {
    Box::pin(async move {
        let p = payload(args);
        let claimed = p["claim"]
            .as_str()
            .and_then(|name| CLAIMS.relock().remove(name));
        let bytes = bin.and_then(|bytes| attachment(&p["data"], bytes));
        let (Some(name), true) = (p["name"].as_str(), claimed.is_some() || bytes.is_some()) else {
            return Ok((
                Some(json!({"ok":false,"error":"No file to send","code":"invalid_path"})),
                None,
            ));
        };
        let part = match &p["part"] {
            Value::Null => None,
            part => Some(peer::Part {
                upload: part["upload"]
                    .as_str()
                    .filter(|s| (8..=64).contains(&s.len()))
                    .ok_or_else(|| Fault::invalid_params("Invalid part"))?
                    .to_owned(),
                index: part["index"]
                    .as_u64()
                    .ok_or_else(|| Fault::invalid_params("Invalid part"))?,
                last: part["last"] == true,
            }),
        };
        let bytes = bytes.unwrap_or_default();
        let tab = p["tabId"].as_str();
        let to = match rooms_host(&ctx, tab) {
            Some(host) => host,
            None => workspace(&ctx, tab).await?,
        };
        if let Workspace::Remote { device, tab_id } = to {
            let answer = if let Some(part) = part {
                peer::upload_part(&ctx, &device, &tab_id, name, part, &bytes).await?
            } else {
                let file = match &claimed {
                    Some(claimed) => peer::File::Disk {
                        path: claimed.path.clone(),
                        size: claimed.size,
                    },
                    None => peer::File::Held(bytes),
                };
                peer::upload(&ctx, &device, &tab_id, name, &file).await?
            };
            return Ok((Some(answer), None));
        }
        let result = if ctx.caller.window.is_some_and(|win| win < 0) || ctx.caller.conn_id.is_some()
        {
            json!({"ok":false,"error":"This tab runs on this computer","code":"invalid_path"})
        } else {
            use crate::remote::upload_parts;
            let whole = || peer::Part {
                upload: crate::web::uploads::uuid(),
                index: 0,
                last: true,
            };
            let peer::Part {
                upload,
                index,
                last,
            } = part.unwrap_or_else(whole);
            let accepted = upload_parts::accept(
                upload_parts::Part {
                    owner: ctx.caller.window.unwrap_or(0).unsigned_abs(),
                    device_id: crate::web::uploads::LOCAL_DEVICE.to_owned(),
                    upload,
                    index,
                    last,
                    name: name.to_owned(),
                    user_data: ctx.user_data,
                },
                bytes,
            );
            match accepted.await {
                Ok(mut answer) => {
                    answer["ok"] = true.into();
                    answer
                }
                Err(fault) => json!({"ok":false,"error":fault.message,"code":fault.code}),
            }
        };
        Ok((Some(result), None))
    })
}

/// `fs:reveal-copy`: shows a copy "Save a copy" wrote here in Finder or Explorer; any other path is refused.
pub(super) fn reveal_copy(_ctx: IpcContext, args: Vec<Value>) -> Handled {
    let saved = args
        .first()
        .and_then(Value::as_str)
        .filter(|path| SAVED_COPIES.relock().contains(*path))
        .map(str::to_owned);
    Box::pin(async move {
        let Some(saved) = saved else {
            return Ok(Some(
                json!({"ok":false,"error":"Not a copy Momo saved","code":"invalid_path"}),
            ));
        };
        shell::reveal_path(&Scope::detached(), std::path::Path::new(&saved)).await?;
        Ok(Some(json!({"ok":true})))
    })
}

#[cfg(test)]
mod tests;
