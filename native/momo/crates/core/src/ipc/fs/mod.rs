//! Resolve a filesystem request against the calling window's shown tab, once.
//! Main handles the paired link's image cache and binary decoding, and OS/page lifecycle work.
use super::{Handled, HandledBin, IpcContext, shell};
use crate::fs::{
    self as files,
    workspace::{self, Read},
};
use crate::server::{Fault, Scope};
use serde_json::{Value, json};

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
                files::ipc::list_locale().await.unwrap_or_default()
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
                return files::ipc::PORT
                    .ask_value(
                        "remoteMutate",
                        ctx,
                        vec![device.into(), tab_id.into(), mutation, json!(origin)],
                    )
                    .await;
            }
            Workspace::Local(Some(root)) if !root.is_empty() => root,
            _ => return Ok(Some(workspace::failure(workspace::no_workspace()))),
        };
        // Both local and paired-host calls share main's operation-id journal. Keep trash there for the OS service.
        if matches!(
            mutation["op"].as_str(),
            Some("move" | "moveResult" | "trash")
        ) {
            return files::ipc::PORT
                .ask_value(
                    "localMoveOrTrash",
                    ctx,
                    vec![root.into(), mutation, json!(origin)],
                )
                .await;
        }
        let changes = match mutation["op"].as_str() {
            Some("createFile" | "createFolder") => Some(json!([])),
            Some("rename") => Some(json!([mutation["path"]])),
            _ => None,
        };
        let result = workspace::edit(root.clone(), mutation).await;
        if result["ok"] == true
            && let Some(gone) = changes
        {
            let mut event = json!({"cwd": root,"gone":gone});
            if let Some(origin) = origin {
                event["origin"] = origin.into()
            }
            files::ipc::PORT
                .ask_void("changed", ctx, vec![event])
                .await?;
        }
        Ok(Some(result))
    })
}

pub(super) fn search(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let p = payload(args);
        let root = match workspace(&ctx, p["tabId"].as_str()).await? {
            Workspace::Remote { device, tab_id } => {
                let missing = json!({"ok":false,"error":"Tab not found","code":"unknown_tab","matches":[],"files":0,"limited":false});
                let args = vec![
                    "fs.search".into(),
                    json!({"request":p["request"]}),
                    device.into(),
                    tab_id.into(),
                    missing,
                ];
                return files::ipc::PORT.ask_value("remoteRead", ctx, args).await;
            }
            Workspace::Local(root) => root,
        };
        let Some(root) = root.filter(|s| !s.is_empty()) else {
            return Ok(Some(
                json!({"ok":false,"code":"no_workspace","error":"No workspace","files":0,"matches":[],"limited":false}),
            ));
        };
        // V8 owns RegExp syntax/errors. Main also owns the rotating stock-host id and the omp setup gate.
        let port = files::ipc::PORT.connected()?;
        let search: Value = port.ask("prepareSearch", &p["request"]).await?;
        if search.get("host").is_none() {
            return Ok(Some(search));
        }
        let mut params = search["params"].clone();
        params["root"] = root.into();
        match crate::stock::request_in_process(
            port.connection(),
            search["host"]
                .as_str()
                .ok_or_else(|| Fault::internal("Missing stock host"))?,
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

/// A URL belongs to the asking page. Only main observes the lifetime of that page.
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
        let opened = files::media::register(result, owner)?;
        if let Err(fault) = files::ipc::PORT
            .ask_void("watchMediaOwner", ctx, vec![])
            .await
        {
            files::media::release(opened.get("url"), owner);
            return Err(fault);
        }
        Ok(Some(opened))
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

/// A paired page downloads a local file as bytes. A native save still needs its live window's
/// destination dialog; a paired-host file can be streamed from older as well as current hosts.
pub(super) fn save_copy(ctx: IpcContext, args: Vec<Value>, _: Option<Vec<u8>>) -> HandledBin {
    Box::pin(async move {
        let p = payload(args);
        let Some(path) = p["path"].as_str().filter(|s| !s.is_empty()) else {
            return Ok((
                Some(json!({"ok":false,"code":"invalid_path","error":"Invalid path"})),
                None,
            ));
        };
        let target = match workspace(&ctx, p["tabId"].as_str()).await? {
            Workspace::Local(root) if super::local_read_window(&ctx).is_some_and(|win| win < 0) => {
                let (value, bin) = Read::Binary
                    .local(root, json!({"path":path}), String::new())
                    .await;
                return Ok((Some(value), bin));
            }
            Workspace::Local(root) => json!({"root":root}),
            Workspace::Remote { device, tab_id } => json!({"device":device,"tabId":tab_id}),
        };
        files::ipc::PORT
            .ask_value_bin("saveCopy", ctx, vec![json!(path), target], None)
            .await
    })
}

#[cfg(test)]
mod tests;
