//! Renderer-facing file operations. Workspace selection belongs to the caller. Only the
//! resulting absolute paths reach the filesystem primitives shared with paired hosts.
use std::path::Path;

use base64::Engine;
use serde_json::{Value, json};

use super::{list, path, read};
use crate::server::{Fault, Reply};

pub const WRITE_MAX: usize = 2_000_000;
pub const BINARY_MAX: u64 = 100 * 1024 * 1024;

pub fn no_workspace() -> Fault {
    Fault::new("no_workspace", "No workspace")
}

/// Node's resolveWithin uses the supplied spelling of the root and a whole separator boundary.
pub fn within(root: &str, target: &str) -> Result<String, Fault> {
    if root.is_empty() {
        return Err(no_workspace());
    }
    let resolved = path::resolve(cfg!(windows), target, root);
    if resolved == root
        || resolved.strip_prefix(root).is_some_and(|suffix| {
            root.ends_with(std::path::MAIN_SEPARATOR)
                || suffix.starts_with(std::path::MAIN_SEPARATOR)
        })
    {
        Ok(resolved)
    } else {
        Err(Fault::new(
            "path_escapes_workspace",
            "Path escapes the workspace",
        ))
    }
}

fn expand_home(target: &str) -> String {
    if let Some(tail) = target.strip_prefix("~/")
        && let Some(home) = std::env::home_dir()
    {
        return path::host_join(&[&home.to_string_lossy(), tail]);
    }
    target.to_owned()
}

pub fn read_path(root: Option<&str>, target: &Value) -> Result<String, Fault> {
    let target = target
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Fault::new("invalid_path", "Invalid path"))?;
    let raw = expand_home(target);
    if path::is_absolute(cfg!(windows), &raw) {
        Ok(path::host_join(&[&raw]))
    } else {
        within(root.ok_or_else(no_workspace)?, &raw)
    }
}

pub(super) fn relative(root: &str, path: &str) -> String {
    Path::new(path)
        .strip_prefix(root)
        .expect("confined workspace path")
        .iter()
        .map(|part| part.to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

#[derive(Clone, Copy)]
pub enum Read {
    List,
    Text,
    Stat,
    Image,
    Binary,
}

/// Absolute shell paths keep their spelling (including symlink/..); the OS decides existence.
pub fn existing_path(
    root: Option<&str>,
    target: &Value,
    absolute_only: bool,
) -> Result<String, Fault> {
    let path = open_target(root, target.as_str().unwrap_or(""), absolute_only)?;
    std::fs::metadata(&path).map_err(|_| Fault::new("file_not_found", "File not found"))?;
    Ok(path)
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct OpenTarget {
    root: Option<String>,
    #[serde(default)]
    target: Value,
    absolute_only: bool,
}

pub(super) fn existing_path_reply(input: OpenTarget) -> Result<Reply, Fault> {
    Reply::json(
        &match existing_path(input.root.as_deref(), &input.target, input.absolute_only) {
            Ok(path) => json!({"ok":true,"path":path}),
            Err(fault) => failure(fault),
        },
    )
}

impl Read {
    pub fn method(self) -> &'static str {
        match self {
            Self::List => "fs.list",
            Self::Text => "fs.read",
            Self::Stat => "fs.stat",
            Self::Binary => "host.fs.readBinary",
            Self::Image => "fs.readImage",
        }
    }

    pub fn failure(self, fault: Fault) -> Value {
        let mut value = match self {
            Self::List => json!({"entries":[], "truncated":false}),
            Self::Text => json!({"content":"", "binary":false, "size":0, "truncated":false}),
            Self::Stat => json!({"mtimeMs":0,"size":0}),
            Self::Image => json!({"dataUrl":null,"mime":null,"size":0}),
            Self::Binary => {
                json!({"data":{"$binRef":[0,0]}, "mime":"application/octet-stream","size":0,"truncated":false})
            }
        };
        value
            .as_object_mut()
            .unwrap()
            .extend(failure(fault).as_object().unwrap().clone());
        value
    }

    fn run(
        self,
        root: Option<&str>,
        payload: &Value,
        locale: &str,
    ) -> Result<(Value, Option<Vec<u8>>), Fault> {
        let target = || read_path(root, &payload["path"]);
        let max_bytes = || payload.get("maxBytes").cloned();
        let reply = match self {
            Self::List => {
                let root = root.filter(|s| !s.is_empty()).ok_or_else(no_workspace)?;
                let prefix = payload["path"].as_str().unwrap_or("").replace('\\', "/");
                let dir = within(
                    root,
                    prefix
                        .strip_prefix("./")
                        .unwrap_or(&prefix)
                        .trim_matches('/'),
                )?;
                list::list(&list::ListParams {
                    root: root.to_owned(),
                    prefix: relative(root, &dir),
                    dir,
                    max_depth: payload.get("maxDepth").cloned(),
                    max_entries: payload.get("maxEntries").cloned(),
                    hide_dotfiles: payload["filters"]["hideDotfiles"] == true,
                    show_ignored: payload["filters"]["showIgnored"] == true,
                    caps: list::FileCaps {
                        default: 2000.,
                        max: 20000.,
                    },
                    locale: locale.to_owned(),
                })?
            }
            Self::Text => read::read_text(&read::TextParams {
                path: target()?,
                max_bytes: max_bytes(),
            })?,
            Self::Image => read::read_image(&read::ImageParams {
                path: target()?,
                known: None,
            })?,
            Self::Binary => read::read_binary(&read::BinaryParams {
                path: target()?,
                max_bytes: max_bytes(),
                cap: BINARY_MAX as f64,
            })?,
            Self::Stat => read::stat(&read::PathParams { path: target()? })?,
        };
        let mut result: Value =
            serde_json::from_str(reply.result.get()).map_err(Fault::internal)?;
        result["ok"] = true.into();
        match self {
            Self::Image => {
                let mime = result["mime"].as_str().unwrap_or_default();
                let body =
                    base64::engine::general_purpose::STANDARD.encode(reply.bin.unwrap_or_default());
                result["dataUrl"] = format!("data:{mime};base64,{body}").into();
            }
            Self::Stat => {
                result.as_object_mut().unwrap().remove("file");
            }
            Self::Binary => {
                let fields = result.as_object_mut().unwrap();
                if fields.remove("tooLarge") == Some(true.into()) {
                    result["ok"] = false.into();
                    result["code"] = "file_too_large".into();
                    result["error"] = format!(
                        "File is {} bytes, over the {BINARY_MAX}-byte cap",
                        result["size"]
                    )
                    .into();
                }
                let bytes = reply.bin.unwrap_or_default();
                result["data"] = json!({"$binRef":[0,bytes.len()]});
                return Ok((result, Some(bytes)));
            }
            _ => {}
        }
        Ok((result, None))
    }

    pub async fn local(
        self,
        root: Option<String>,
        payload: Value,
        locale: String,
    ) -> (Value, Option<Vec<u8>>) {
        match crate::server::on_pool(
            move || self.run(root.as_deref(), &payload, &locale),
            "Workspace read panicked",
        )
        .await
        .and_then(|r| r)
        {
            Ok(reply) => reply,
            Err(fault) => (
                self.failure(fault),
                matches!(self, Self::Binary).then(Vec::new),
            ),
        }
    }
}

fn open_target(root: Option<&str>, file: &str, absolute_only: bool) -> Result<String, Fault> {
    if super::order::js_trim(file).is_empty() {
        return Err(Fault::new("empty_path", "Empty path"));
    }
    if absolute_only && !path::is_absolute(cfg!(windows), file) {
        return Err(no_workspace());
    }
    let file = expand_home(file);
    if path::is_absolute(cfg!(windows), &file) {
        Ok(file)
    } else {
        within(root.ok_or_else(no_workspace)?, &file)
    }
}

pub fn failure(fault: Fault) -> Value {
    let mut value = json!({"ok":false,"error":fault.message});
    if fault.code != "io" && fault.code != "internal" {
        value["code"] = fault.code.as_ref().into()
    }
    value
}

pub async fn edit(root: String, mutation: Value) -> Value {
    if root.is_empty() {
        return failure(no_workspace());
    }
    super::move_journal::run(root, mutation, |root, mutation| async move {
        crate::server::on_pool(
            move || super::mutate::local_edit(root, mutation),
            "Workspace edit panicked",
        )
        .await
        .and_then(|r| r)
        .unwrap_or_else(failure)
    })
    .await
}

pub async fn resolve_media(root: Option<String>, target: Value) -> Value {
    crate::server::on_pool(
        move || {
            let path = read_path(root.as_deref(), &target)?;
            let reply = read::resolve_media(&read::MediaParams {
                path: path.clone(),
                web_blob_max_bytes: None,
            })?;
            let mut value: Value =
                serde_json::from_str(reply.result.get()).map_err(Fault::internal)?;
            value["ok"] = true.into();
            value["abs"] = path.into();
            Ok(value)
        },
        "Resolving media panicked",
    )
    .await
    .and_then(|r| r)
    .unwrap_or_else(failure)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tab_without_a_folder_cannot_resolve_a_relative_read_or_shell_path() {
        assert_eq!(
            read_path(Some(""), &json!("note")).unwrap_err().code,
            "no_workspace"
        );
        assert_eq!(
            open_target(Some(""), "note", false).unwrap_err().code,
            "no_workspace"
        );
    }
}
