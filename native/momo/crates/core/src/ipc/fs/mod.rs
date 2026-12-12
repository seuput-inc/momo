//! Resolve a filesystem request against the calling window's shown tab, once.
//! Main handles the paired link's image cache and binary decoding, and page lifecycle work. The core tells every
//! page what a write took away (`fs:changed`) and reveals the copies a save wrote (`fs:reveal-copy`).
use super::{Handled, HandledBin, IpcContext, shell, shell_request};
use crate::fs::{
    self as files,
    workspace::{self, Read},
};
use crate::server::{Fault, Scope};
use momo_base::relock::Relock;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::{LazyLock, Mutex};

/// The copies "Save a copy" wrote on this computer: only these are revealed for `fs:reveal-copy` (its toast's "Reveal
/// in Finder", whatever tab is in front).
static SAVED_COPIES: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);

/// `fs:changed` to every desktop window (the shell's `pages.broadcast`) and every paired page (its router), as main's
/// `everywhere` sent it.
fn everywhere(channel: &str, data: Value) {
    crate::pages::send(&crate::web::router::paired_windows(), channel, &data);
    momo_base::ipc::pages::broadcast(channel, data);
}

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
    everywhere("fs:changed", event);
}

pub(crate) enum Workspace {
    Local(Option<String>),
    Remote { device: String, tab_id: String },
}

pub(super) async fn workspace(ctx: &IpcContext, tab: Option<&str>) -> Result<Workspace, Fault> {
    // Match callerFromCorePort: a paired connection cannot select a native BrowserWindow.
    // A main-delegated caller explicitly routed to a window can still use its workspace.
    let Some(win) = ctx.caller.window.filter(|win| {
        *win != 0
            && (*win < 0 || ctx.caller.conn_id.is_none() || ctx.caller.native_window == Some(false))
    }) else {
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
    let tab = args.get(1).and_then(Value::as_str);
    let marked = tab == Some("~this-computer");
    let this_computer = marked
        && ctx.caller.window.is_some_and(|win| win > 0)
        && ctx.caller.conn_id.is_none()
        && ctx.caller.device_id.is_none()
        && ctx.caller.native_window != Some(false);
    let root = if this_computer {
        None
    } else {
        match workspace(&ctx, tab.filter(|_| !marked)).await? {
            Workspace::Remote { .. } => {
                return Ok(Some(
                    json!({"ok":false,"code":"remote_path_native","error":"The file is on another device"}),
                ));
            }
            Workspace::Local(root) => root,
        }
    };
    let target = args.into_iter().next().unwrap_or_default();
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
    mut params: Value,
    mut failure: Value,
) -> Result<(Value, Option<String>), Fault> {
    let cwd = match ctx.caller.window {
        Some(win) => crate::pool::file_peer_cwd(win, device.to_owned(), tab.to_owned()).await?,
        None => None,
    };
    let Some(cwd) = cwd else {
        return Ok((failure, None));
    };
    params["cwd"] = json!(cwd);
    params["rtab"] = json!(tab);
    let result = crate::remote::devices::host_call::page_result(device, method, params, None)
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
    Ok((result, Some(cwd)))
}

async fn read_file(ctx: IpcContext, args: Vec<Value>, op: Read) -> crate::ipc::BinOutcome {
    let p = payload(args);
    let (value, bytes) = match workspace(&ctx, p["tabId"].as_str()).await? {
        Workspace::Remote { device, tab_id } => {
            let mut failure = op.failure(Fault::new("unknown_tab", "Tab not found"));
            if matches!(op, Read::Binary) {
                failure.as_object_mut().unwrap().remove("data");
            }
            let fields: &[&str] = match op {
                Read::List => &["path", "maxDepth", "maxEntries", "filters"],
                Read::Text | Read::Binary => &["path", "maxBytes"],
                Read::Image | Read::Stat => &["path"],
            };
            let request = Value::Object(
                fields
                    .iter()
                    .filter_map(|&key| p.get(key).map(|v| (key.to_owned(), v.clone())))
                    .collect(),
            );
            if !matches!(op, Read::Binary | Read::Image) {
                let (result, _) =
                    peer_file_call(&ctx, &device, &tab_id, op.method(), request, failure).await?;
                return Ok((Some(result), None));
            }
            let args = vec![
                json!(op.method()),
                request,
                json!(device),
                json!(tab_id),
                failure,
            ];
            return files::ipc::PORT
                .ask_value_bin("remoteRead", ctx, args, None)
                .await;
        }
        Workspace::Local(root) => {
            let locale = if matches!(op, Read::List) {
                files::ipc::list_locale()
            } else {
                String::new()
            };
            op.local(root, p, locale).await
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
pub(super) fn read_binary(ctx: IpcContext, args: Vec<Value>, _: Option<Vec<u8>>) -> HandledBin {
    Box::pin(read_file(ctx, args, Read::Binary))
}

pub(super) fn format(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let mut p = payload(args);
        let Workspace::Local(root) = workspace(&ctx, p["tabId"].as_str()).await? else {
            return Ok(Some(
                json!({"ok":false,"code":"remote","error":"Formatting runs only on this computer's tabs"}),
            ));
        };
        let store = ctx
            .user_data
            .as_ref()
            .ok_or_else(workspace::no_workspace)?
            .join("formatter-trust.json");
        let env = async {
            Ok(files::ipc::PORT
                .connected()?
                .ask("formatEnv", &json!({}))
                .await?)
        };
        Ok(Some(
            files::workspace_format(
                root,
                p.get_mut("request").map(Value::take).unwrap_or_default(),
                store,
                env,
            )
            .await,
        ))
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
        let mut result = workspace::edit(root.clone(), mutation.clone()).await;
        if let Some(path) = result.as_object_mut().and_then(|o| o.remove("trashPath"))
            && let Err(fault) =
                shell_request::<Value>("shell.trashItem", &json!({"path":path})).await
        {
            return Ok(Some(json!({"ok":false,"error":fault.message})));
        }
        tell_changed(&root, None, &mutation, &result, origin);
        Ok(Some(result))
    })
}

fn desktop_stock() -> Result<(&'static str, crate::server::Events), Fault> {
    crate::stock::desktop()
        .ok_or_else(|| Fault::new("fs_unavailable", "The desktop stock host is not connected"))
}

/// Literal queries need no JS engine. Match the paired host's searchPattern, including JS string lengths.
fn literal_search(request: &Value) -> Option<Value> {
    let query = request["query"].as_str()?;
    let glob = request["glob"].as_str()?;
    if request["regex"] != false
        || query.is_empty()
        || query.encode_utf16().count() > 1000
        || glob.encode_utf16().count() > 200
    {
        return None;
    }
    let mut pattern = String::with_capacity(query.len());
    for ch in query.chars() {
        if r".*+?^${}()|[]\".contains(ch) {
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
        let Some(root) = root.filter(|s| !s.is_empty()) else {
            return Ok(Some(
                json!({"ok":false,"code":"no_workspace","error":"No workspace","files":0,"matches":[],"limited":false}),
            ));
        };
        let request = &p["request"];
        let mut params = if request["regex"] == true {
            // The V8 syntax check supplies the same error text as the paired host's search.
            let search: Value = files::ipc::PORT
                .connected()?
                .ask("prepareSearch", request)
                .await?;
            if search["ok"] != true {
                return Ok(Some(search));
            }
            search["params"].clone()
        } else if let Some(params) = literal_search(request) {
            params
        } else {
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
            Ok(mut result) => {
                result["ok"] = true.into();
                Ok(Some(result))
            }
            Err(fault) => Ok(Some(
                json!({"ok":false,"files":0,"matches":[],"limited":false,"error":fault.message}),
            )),
        }
    })
}

/// Convert the attachment through the installed omp worker, the same image path used for a phone photo.
pub(super) fn image_to_model(_: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let image = args.first().unwrap_or(&Value::Null);
        let (Some(data), Some(mime)) = (image["data"].as_str(), image["mimeType"].as_str()) else {
            return Err(Fault::new("invalid_path", "No picture to convert").marked());
        };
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
        .map(Some)
    })
}

/// A URL belongs to the asking window. Its close and the registration run on the pool thread.
pub(super) fn media_stream(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let p = payload(args);
        let Workspace::Local(root) = workspace(&ctx, p["tabId"].as_str()).await? else {
            return Ok(Some(
                json!({"ok":false,"error":"This file is on a paired device","code":"remote_path_native"}),
            ));
        };
        let result = workspace::resolve_media(root, p["path"].clone()).await;
        if result["ok"] != true {
            return Ok(Some(result));
        }
        let owner = files::media::owner(&ctx);
        crate::pool::register_media(owner, result).await.map(Some)
    })
}

pub(super) fn notebook(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let tab = args.first().and_then(Value::as_str);
        let target = match workspace(&ctx, tab).await? {
            Workspace::Remote { .. } => json!({"remote":true,"root":null}),
            Workspace::Local(root) => json!({"remote":false,"root":tab.and(root.as_deref())}),
        };
        files::ipc::PORT
            .ask_value(
                "notebook",
                ctx,
                vec![
                    args.first().cloned().unwrap_or_default(),
                    args.get(1).cloned().unwrap_or_default(),
                    target,
                ],
            )
            .await
    })
}

/// A paired download probes the remote source in main before showing the same sheet as a local copy.
/// This is a core method on the trusted connection, never a page channel.
pub(super) fn register(registry: &mut crate::server::Registry) {
    registry.add("fs.saveDestination", |call| {
        #[derive(serde::Deserialize)]
        struct Destination {
            wc: i64,
            name: String,
        }
        Box::pin(async move {
            let Destination { wc, name } = call.params()?;
            crate::server::Reply::json(&save_destination(wc, &name).await?)
        })
    });
}

async fn save_destination(wc: i64, name: &str) -> Result<Option<String>, Fault> {
    let chosen: Option<String> =
        shell_request("fs.saveDestination", &json!({"wc":wc,"defaultPath":name})).await?;
    Ok(chosen.filter(|s| !s.is_empty()))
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
    let name = source
        .rsplit(['/', '\\'])
        .find(|s| !s.is_empty())
        .unwrap_or("file");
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
        let p = payload(args);
        let Some(path) = p["path"].as_str().filter(|s| !s.is_empty()) else {
            return Ok((
                Some(json!({"ok":false,"code":"invalid_path","error":"Invalid path"})),
                None,
            ));
        };
        let window = super::local_read_window(&ctx);
        let (value, bin) = match workspace(&ctx, p["tabId"].as_str()).await? {
            Workspace::Local(root) if window.is_some_and(|win| win < 0) => {
                let (value, bin) = Read::Binary
                    .local(root, json!({"path":path}), String::new())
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
                files::ipc::PORT
                    .ask_value_bin(
                        "saveRemote",
                        ctx,
                        vec![json!(path), json!({"device":device,"tabId":tab_id})],
                        None,
                    )
                    .await?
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

pub(super) fn upload_to_host(
    ctx: IpcContext,
    args: Vec<Value>,
    bin: Option<Vec<u8>>,
) -> HandledBin {
    Box::pin(async move {
        use crate::web::uploads;
        let p = payload(args);
        let (Some(name), Some(bytes)) = (
            p["name"].as_str(),
            bin.and_then(|bytes| attachment(&p["data"], bytes)),
        ) else {
            return Ok((
                Some(json!({"ok":false,"error":"No file to send","code":"invalid_path"})),
                None,
            ));
        };
        if let Workspace::Remote { device, tab_id } = workspace(&ctx, p["tabId"].as_str()).await? {
            let target = json!({"tabId":tab_id,"device":device,"name":name,"data":{"$binRef":[0,bytes.len()]}});
            return files::ipc::PORT
                .ask_value_bin("uploadRemote", ctx, vec![target], Some(bytes))
                .await;
        }
        let result = if ctx.caller.window.is_some_and(|win| win < 0) || ctx.caller.conn_id.is_some()
        {
            json!({"ok":false,"error":"This tab runs on this computer","code":"invalid_path"})
        } else if let Some(dir) = ctx.user_data {
            match uploads::open(&dir)
                .store(
                    momo_base::clock::now_ms() as i64,
                    uploads::Limits::default(),
                    uploads::LOCAL_DEVICE,
                    name,
                    bytes,
                )
                .await
            {
                Ok(upload) => json!({"ok":true,"path":upload.path}),
                Err(error) => {
                    let mut answer = json!({"ok":false,"error":error.message});
                    match error.status {
                        413 => answer["code"] = "file_too_large".into(),
                        429 => answer["code"] = "upload_refused".into(),
                        _ => {}
                    }
                    answer
                }
            }
        } else {
            json!({"ok":false,"error":"This computer does not take attached files","code":"unsupported"})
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
