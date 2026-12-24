//! Workspace files for the Files panel, the file viewer and a paired device's tabs (was
//! `src/main/workspace-fs.ts`). Page calls and every mutation resolve paths here. Main resolves its other reads with node's `path` rules
//! (`resolveWithin` confinement, `~` expansion), then hands absolute paths here; this side does the disk work and
//! every rule after it: the walk with its ignore rules, caps and name order, text decoding, the size caps, the
//! Files panel's validation and writes. A failure is a fault whose code is the app's `IpcErrorCode` (`io` when the
//! TypeScript set none) and whose message is node's text.

mod agent_files;
pub mod bot_package_pick;
pub mod disk;
pub mod error;
mod format;
pub use format::workspace_format;
pub mod frames;
mod ignore;
mod launch;
pub use launch::{default_workspace, startup_cwd};
mod launcher_path;
pub use launcher_path::is_launcher;
mod list;
pub mod media;
pub mod media_cache;
pub mod mime;
mod move_journal;
mod mutate;
pub mod order;
pub mod path;
pub mod picture;
pub mod preview;
pub mod read;
pub mod save_copy;
mod sidebar;
pub use sidebar::linked_root;
pub mod video;
pub mod workspace;

use serde_json::Value;

use crate::server::{Fault, Registry, Reply};

/// Methods whose work runs whole on the blocking pool (`blocking`).
macro_rules! on_disk {
    ($registry:expr, $($name:literal => |$call:ident| $work:expr),+ $(,)?) => {
        $($registry.add($name, |$call| Box::pin(blocking(move || $work)));)+
    };
}

pub fn register(registry: &mut Registry) {
    on_disk!(registry,
        "fs.offerPickedBotPackage" => |call| bot_package_pick::native(call),
        "fs.agentFile" => |call| agent_files::run(call),
        "fs.initialCwd" => |call| launch::initial_cwd(call.params()?),
        "fs.defaultWorkspace" => |call| launch::workspace(call.params()?),
        "fs.existingLocalPath" => |call| workspace::existing_path_reply(call.params()?),
        "fs.isLauncherPath" => |call| launcher_path::classify(call.params()?),
        "fs.list" => |call| list::list(&call.params()?),
        "fs.listDirs" => |call| list::list_dirs(&call.params()?),
        "fs.readText" => |call| read::read_text(&call.params()?),
        "fs.readBinary" => |call| read::read_binary(&call.params()?),
        "fs.readRange" => |call| read::read_range(&call.params()?),
        "fs.readImage" => |call| read::read_image(&call.params()?, None),
        "fs.resolveMedia" => |call| read::resolve_media(&call.params()?),
        "fs.stat" => |call| read::stat(&call.params()?),
        "fs.directory" => |call| read::directory(&call.params()?),
        "fs.saveCopy" => |call| save_copy::save(call.params()?),
        "fs.sidebarFolder" => |call| sidebar::folder(call.params()?),
        "fs.media.open" => |call| media::open_reply(&call.params()?),
    );
    registry.add("fs.mutate", |call| {
        Box::pin(async move {
            #[derive(serde::Deserialize)]
            struct Input {
                root: String,
                #[serde(default)]
                request: Value,
            }
            let Input { root, mut request } = call.params()?;
            if request["op"] == "write"
                && let Some(bytes) = call.bin
            {
                request["content"] = String::from_utf8(bytes)
                    .map_err(Fault::invalid_params)?
                    .into();
            }
            Reply::json(&workspace::edit(root, request).await)
        })
    });
    registry.add("fs.workspaceFormat", |call| {
        Box::pin(async move {
            #[derive(serde::Deserialize)]
            struct Input {
                root: Option<String>,
                #[serde(default)]
                request: Value,
                store: std::path::PathBuf,
                #[serde(default)]
                env: std::collections::BTreeMap<String, String>,
            }
            let Input {
                root,
                request,
                store,
                env,
            } = call.params()?;
            Reply::json(&workspace_format(root, request, store, env).await)
        })
    });
}

/// Disk work runs on tokio's blocking pool, so a slow listing never holds a small read behind it.
async fn blocking(
    work: impl FnOnce() -> Result<Reply, Fault> + Send + 'static,
) -> Result<Reply, Fault> {
    crate::server::on_pool(work, "The file system call panicked").await?
}

/// `clampInt`: a finite number floored into `[min, max]`; anything else (absent, not a number) is `fallback`.
/// JSON carries no NaN or infinity, which were `fallback` there too.
fn clamp_int(value: Option<&Value>, min: f64, max: f64, fallback: f64) -> f64 {
    match value.and_then(Value::as_f64) {
        Some(number) if number.is_finite() => number.floor().max(min).min(max),
        _ => fallback,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamps_like_the_typescript() {
        let n = |v: Value| clamp_int(Some(&v), 1.0, 16.0, 8.0);
        assert_eq!(n(serde_json::json!(3.9)), 3.0);
        assert_eq!(n(serde_json::json!(-4)), 1.0);
        assert_eq!(n(serde_json::json!(99)), 16.0);
        assert_eq!(n(serde_json::json!("5")), 8.0);
        assert_eq!(n(Value::Null), 8.0);
        assert_eq!(clamp_int(None, 1.0, 16.0, 8.0), 8.0);
    }
}
