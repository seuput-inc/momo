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

/// Compare whole components so Windows roots can mix separators just like the resolved target.
pub fn within(root: &str, target: &str) -> Result<String, Fault> {
    if root.is_empty() {
        return Err(no_workspace());
    }
    let resolved = path::resolve(cfg!(windows), target, root);
    if Path::new(&resolved).starts_with(root) {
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

fn image_url(params: read::ImageParams) -> Result<Value, Fault> {
    let reply = read::read_image(&params)?;
    let mut result: Value = serde_json::from_str(reply.result.get()).map_err(Fault::internal)?;
    result["ok"] = true.into();
    result["dataUrl"] = match reply.bin {
        Some(bytes) => {
            let mime = result["mime"].as_str().unwrap_or_default();
            let body = base64::engine::general_purpose::STANDARD.encode(bytes);
            format!("data:{mime};base64,{body}").into()
        }
        None => Value::Null, // The peer already has the matching bytes.
    };
    Ok(result)
}

/// The host supplies the attached tab's folder. Never use the requesting computer's cwd.
pub async fn peer_image(root: Option<String>, request: Value) -> Value {
    crate::server::on_pool(
        move || {
            let raw = request["path"].as_str().unwrap_or_default();
            if raw.encode_utf16().count() > 4096
                || raw.contains('\0')
                || raw.starts_with(['/', '\\']) && raw[1..].starts_with(['/', '\\'])
                || !super::mime::viewer(&[], raw).starts_with("image/")
            {
                return Err(Fault::new("invalid_path", "Invalid image path"));
            }
            let path = read_path(root.as_deref(), &request["path"])?;
            image_url(read::ImageParams {
                path,
                known: request.get("known").cloned(),
                // 16 MB of base64 plus the JSON envelope fits a 16 MiB link frame.
                cap: Some(12_000_000),
            })
        },
        "Reading a paired image panicked",
    )
    .await
    .and_then(|r| r)
    .unwrap_or_else(|fault| Read::Image.failure(fault))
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

pub const READ_IMAGE: &str = "fs.readImage";

impl Read {
    pub fn method(self) -> &'static str {
        match self {
            Self::List => "fs.list",
            Self::Text => "fs.read",
            Self::Stat => "fs.stat",
            Self::Binary => "host.fs.readBinary",
            Self::Image => READ_IMAGE,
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
        binary_cap: u64,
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
            Self::Image => {
                return image_url(read::ImageParams {
                    path: target()?,
                    known: None,
                    cap: None,
                })
                .map(|image| (image, None));
            }
            Self::Binary => read::read_binary(&read::BinaryParams {
                path: target()?,
                max_bytes: max_bytes(),
                cap: binary_cap as f64,
            })?,
            Self::Stat => read::stat(&read::PathParams { path: target()? })?,
        };
        let mut result: Value =
            serde_json::from_str(reply.result.get()).map_err(Fault::internal)?;
        result["ok"] = true.into();
        match self {
            Self::Stat => {
                result.as_object_mut().unwrap().remove("file");
            }
            Self::Binary => {
                let fields = result.as_object_mut().unwrap();
                if fields.remove("tooLarge") == Some(true.into()) {
                    result["ok"] = false.into();
                    result["code"] = "file_too_large".into();
                    result["error"] = format!(
                        "File is {} bytes, over the {binary_cap}-byte cap",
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

    /// The frame holds base64, so apply the peer cap before opening a whole file.
    /// A range request never supplies its own read cap or absolute root.
    pub async fn peer_binary(
        root: Option<String>,
        payload: Value,
        range: Option<(u64, u64)>,
    ) -> Value {
        const PEER_MAX: u64 = 11 * 1024 * 1024;
        crate::server::on_pool(
            move || {
                let (mut result, bytes) = if let Some((offset, length)) = range {
                    let path = read_path(root.as_deref(), &payload["path"])?;
                    let reply = read::read_range(&read::RangeParams {
                        path,
                        offset,
                        length: Some(length.into()),
                        cap: length as f64,
                    })?;
                    let mut meta: Value =
                        serde_json::from_str(reply.result.get()).map_err(Fault::internal)?;
                    meta["ok"] = true.into();
                    (meta, reply.bin)
                } else {
                    Self::Binary.run(root.as_deref(), &payload, "", PEER_MAX)?
                };
                result["data"] = base64::engine::general_purpose::STANDARD
                    .encode(bytes.unwrap_or_default())
                    .into();
                Ok(result)
            },
            "Reading paired file panicked",
        )
        .await
        .and_then(|r| r)
        .unwrap_or_else(|fault| {
            let mut result = Self::Binary.failure(fault);
            result["data"] = "".into();
            result
        })
    }

    pub async fn local(
        self,
        root: Option<String>,
        payload: Value,
        locale: String,
    ) -> (Value, Option<Vec<u8>>) {
        match crate::server::on_pool(
            move || self.run(root.as_deref(), &payload, &locale, BINARY_MAX),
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
    fn mixed_bot_root_separators_preserve_the_workspace_boundary() {
        let home = tempfile::tempdir().unwrap();
        let bot = home.path().join(".momo/bots/유유");
        let root = bot.to_str().unwrap();
        let image = "Application Support/preview.png";
        assert_eq!(Path::new(&within(root, image).unwrap()), bot.join(image));
        for outside in ["../preview.png", "../유유2/preview.png"] {
            assert_eq!(
                within(root, outside).unwrap_err().code,
                "path_escapes_workspace"
            );
        }
    }

    #[tokio::test]
    async fn paired_images_check_paths_and_the_link_limit_before_reading_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let root = Some(dir.path().to_string_lossy().into_owned());
        for path in ["//other/shot.png", "shot.txt", "../outside.png"] {
            let reply = peer_image(root.clone(), json!({"path":path})).await;
            assert_eq!(reply["ok"], false);
            assert!(reply["dataUrl"].is_null());
            assert_eq!(
                reply["code"],
                if path.starts_with("..") {
                    "path_escapes_workspace"
                } else {
                    "invalid_path"
                }
            );
        }
        let file = dir.path().join("large.jpg");
        std::fs::File::create(&file)
            .unwrap()
            .set_len(12_000_001)
            .unwrap();
        let reply = peer_image(root, json!({"path":file})).await;
        assert_eq!(reply["code"], "image_too_large");
    }

    /// The chat's `Model3D` viewer reads its model (`.glb`, `.gltf`, `.obj` and its `.mtl`, `.fbx`, `.stl`, `.ply`,
    /// `.dae`) through the viewer's binary read on every surface: this computer's tab, a paired host's tab (base64 in
    /// one link frame) and, through this computer, the phone's page.
    #[tokio::test]
    async fn a_3d_model_is_read_with_its_type_inside_the_tab_folder_and_under_the_link_limit() {
        let dir = tempfile::tempdir().unwrap();
        let root = Some(dir.path().to_string_lossy().into_owned());
        let glb = b"glTF\x02\0\0\0\x0c\0\0\0";
        let gltf = br#"{"asset":{"version":"2.0"}}"#;
        std::fs::create_dir(dir.path().join("models")).unwrap();
        std::fs::write(dir.path().join("models/house.glb"), glb).unwrap();
        std::fs::write(dir.path().join("models/scene.gltf"), gltf).unwrap();
        // A picture renamed to a model keeps the type its bytes have.
        std::fs::write(dir.path().join("models/fake.glb"), b"\x89PNG\r\n\x1a\n").unwrap();
        let obj = b"mtllib crate.mtl\nv 0 0 0\n";
        let mtl = b"newmtl wood\nKd 1 1 1\n";
        let fbx = b"Kaydara FBX Binary  \0\x1a\0\xe8\x1c\0\0";
        let stl = b"solid bracket\nendsolid bracket\n";
        let ply = b"ply\nformat ascii 1.0\nend_header\n";
        let dae = br#"<?xml version="1.0"?><COLLADA version="1.4.1"/>"#;
        for (name, body) in [
            ("crate.obj", obj.as_slice()),
            ("crate.mtl", mtl),
            ("knight.fbx", fbx),
            ("bracket.stl", stl),
            ("room.ply", ply),
            ("rig.dae", dae),
            ("fake.fbx", b"PK\x03\x04"),
        ] {
            std::fs::write(dir.path().join("models").join(name), body).unwrap();
        }

        let cases: [(&str, &str, &[u8]); 10] = [
            ("models/house.glb", "model/gltf-binary", glb),
            ("models/scene.gltf", "model/gltf+json", gltf),
            ("models/fake.glb", "image/png", b"\x89PNG\r\n\x1a\n"),
            ("models/crate.obj", "model/obj", obj),
            ("models/crate.mtl", "model/mtl", mtl),
            ("models/knight.fbx", "application/vnd.autodesk.fbx", fbx),
            ("models/bracket.stl", "model/stl", stl),
            ("models/room.ply", "application/x-ply", ply),
            ("models/rig.dae", "model/vnd.collada+xml", dae),
            ("models/fake.fbx", "application/zip", b"PK\x03\x04"),
        ];
        for (path, mime, body) in cases {
            let (local, bytes) = Read::Binary
                .local(root.clone(), json!({"path":path}), String::new())
                .await;
            assert_eq!(local["ok"], true, "{local}");
            assert_eq!(local["mime"], mime, "{path}");
            assert_eq!(bytes.as_deref(), Some(body), "{path}");

            let peer = Read::peer_binary(root.clone(), json!({"path":path}), None).await;
            assert_eq!(peer["ok"], true, "{peer}");
            assert_eq!(peer["mime"], mime, "{path}");
            let sent = base64::engine::general_purpose::STANDARD
                .decode(peer["data"].as_str().unwrap())
                .unwrap();
            assert_eq!(sent, body, "{path}");
        }

        // A relative model path never leaves the tab's folder, on this computer or a paired host.
        for outside in [
            "../outside.glb",
            "models/../../outside.glb",
            "../outside.fbx",
            "models/../../textures/skin.mtl",
        ] {
            let (local, bytes) = Read::Binary
                .local(root.clone(), json!({"path":outside}), String::new())
                .await;
            assert_eq!(local["code"], "path_escapes_workspace", "{outside}");
            assert_eq!(bytes.as_deref(), Some(&[][..]));
            let peer = Read::peer_binary(root.clone(), json!({"path":outside}), None).await;
            assert_eq!(peer["ok"], false);
            assert_eq!(peer["code"], "path_escapes_workspace", "{outside}");
            assert_eq!(peer["data"], "");
        }
        // Without a folder a relative path names nothing.
        let peer = Read::peer_binary(None, json!({"path":"models/house.glb"}), None).await;
        assert_eq!(peer["code"], "no_workspace");

        // A model over the link's frame is refused with its size and type before any of its bytes are read.
        let large = dir.path().join("models/large.glb");
        std::fs::File::create(&large)
            .unwrap()
            .set_len(11 * 1024 * 1024 + 1)
            .unwrap();
        let peer = Read::peer_binary(root, json!({"path":large}), None).await;
        assert_eq!(peer["ok"], false);
        assert_eq!(peer["code"], "file_too_large");
        assert_eq!(peer["mime"], "model/gltf-binary");
        assert_eq!(peer["size"], 11 * 1024 * 1024 + 1);
        assert_eq!(peer["data"], "");
    }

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
