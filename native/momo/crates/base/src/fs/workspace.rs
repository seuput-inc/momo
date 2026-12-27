//! Renderer-facing file operations. Workspace selection belongs to the caller. Only the
//! resulting absolute paths reach the filesystem primitives shared with paired hosts.
use std::path::{Component, Path, PathBuf};

use base64::Engine;
use serde_json::{Value, json};

use super::error::Codes;
use super::{disk, list, path, read};
use crate::server::{Fault, Reply};

pub const WRITE_MAX: usize = 2_000_000;
pub const BINARY_MAX: u64 = 100 * 1024 * 1024;

pub fn no_workspace() -> Fault {
    Fault::new("no_workspace", "No workspace")
}

fn escapes_workspace() -> Fault {
    Fault::new("path_escapes_workspace", "Path escapes the workspace")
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
        Err(escapes_workspace())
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
    Range { offset: u64, length: u64 },
}

/// A chat picture is addressed on the computer that owns the tab. No path from the other
/// computer is part of this reference. These originals outlive the outbox and the media cache.
pub const IMAGE_SNAPSHOTS: &str = "chat-images";
pub const IMAGE_REFERENCE: &str = "momo-image:";

pub fn image_digest(name: &str) -> bool {
    name.len() == 64
        && name
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn stored_image(store: &Path, file: &Path) -> Result<String, Fault> {
    if file.parent() != Some(store)
        || !file
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(image_digest)
        || ![store, file]
            .iter()
            .all(|p| std::fs::symlink_metadata(p).is_ok_and(|m| !disk::linked(&m)))
    {
        return Err(invalid_path());
    }
    real_file(
        store.to_str(),
        file.to_str().ok_or_else(invalid_path)?,
        true,
    )
}

/// Both the profile and the tab's working folder come from the host. Neither is a request field.
/// Absolute pictures with a known suffix may live outside the tab (e.g. a screenshot in uploads).
/// For a suffixless file, only the workspace and the profile's content-addressed store qualify.
fn image_path(
    root: Option<&str>,
    profile: Option<&Path>,
    path: &str,
    raw: &str,
    peer: bool,
) -> Result<String, Fault> {
    let file = Path::new(path);
    if let Some(store) = profile.map(|p| p.join("agent-attachments"))
        && file.starts_with(&store)
    {
        return stored_image(&store, file);
    }
    let in_workspace = root.is_some_and(|root| !root.is_empty() && file.starts_with(root));
    if file.extension().is_none() {
        if !in_workspace {
            return Err(escapes_workspace());
        }
    } else if peer && !super::mime::viewer(&[], raw).starts_with("image/") {
        return Err(invalid_path());
    }
    real_file(root, path, in_workspace)
}

/// A source must qualify for the same read a paired tab could make. A snapshot survives
/// the caller, so disallow links in its path even when an ordinary preview could follow them.
pub fn image_source(root: &str, profile: &Path, raw: &str) -> Result<PathBuf, Fault> {
    let target = Value::from(raw);
    checked_path(&target)?;
    let path = read_path(Some(root), &target)?;
    let resolved = image_path(Some(root), Some(profile), &path, raw, true)?;
    let mut part = PathBuf::new();
    for component in Path::new(&path).components() {
        part.push(component);
        if !matches!(component, Component::Normal(_)) {
            continue;
        }
        // macOS exposes the system temporary folders through these two root aliases.
        #[cfg(target_os = "macos")]
        if part == Path::new("/var") || part == Path::new("/tmp") {
            continue;
        }
        if !std::fs::symlink_metadata(&part).is_ok_and(|m| !disk::linked(&m)) {
            return Err(invalid_path());
        }
    }
    // Re-resolve the caller's spelling after checking its components. A link
    // swapped into that path cannot select a different source.
    let real = disk::realpath(&path).map_err(|_| invalid_path())?;
    if disk::spelled(&real) != resolved {
        return Err(invalid_path());
    }
    Ok(real)
}

fn image_url(
    root: Option<&str>,
    profile: Option<&Path>,
    request: &Value,
    peer: bool,
) -> Result<Value, Fault> {
    let raw = checked_path(&request["path"])?;
    let digest = raw.strip_prefix(IMAGE_REFERENCE);
    let path = if let Some(name) = digest {
        if !image_digest(name) {
            return Err(invalid_path());
        }
        let store = profile.ok_or_else(invalid_path)?.join(IMAGE_SNAPSHOTS);
        stored_image(&store, &store.join(name))?
    } else {
        let path = read_path(root, &request["path"])?;
        image_path(root, profile, &path, raw, peer)?
    };
    let reply = read::read_image(
        &read::ImageParams {
            path,
            digest: digest.map(str::to_owned),
            known: request.get("known").filter(|_| peer).cloned(),
            // 16 MB of base64 plus the JSON envelope fits a 16 MiB link frame.
            cap: peer.then_some(12_000_000),
            shown: (request["shown"] == true)
                .then(|| read::Shown(profile.map(super::media_cache::MediaCache::new))),
        },
        Some(raw),
    )?;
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
pub async fn peer_image(root: Option<String>, profile: Option<PathBuf>, request: Value) -> Value {
    crate::server::on_pool(
        move || image_url(root.as_deref(), profile.as_deref(), &request, true),
        "Reading a paired image panicked",
    )
    .await
    .and_then(|r| r)
    .unwrap_or_else(|fault| Read::Image.failure(fault))
}

/// A paired host's name for `fs:file-preview` (`IPC_COMMANDS.FS_FILE_PREVIEW` on this computer).
pub const FILE_PREVIEW: &str = "host.fs.filePreview";

/// An attachment card's answer and, when the file carried no picture of its own, the absolute path the computer's
/// thumbnailer may draw one for (`Preview::os_thumbnail`).
pub struct FilePreview {
    pub answer: Value,
    pub os_thumbnail: Option<String>,
}

/// `IpcFsFilePreviewResult` for a file that cannot be read.
pub fn preview_failure(fault: Fault) -> Value {
    let mut value = json!({"size":0,"mtimeMs":0});
    value
        .as_object_mut()
        .unwrap()
        .extend(failure(fault).as_object().unwrap().clone());
    value
}

/// The card of `request.path` (relative to the tab's folder `root`, or absolute), with nothing new while it still
/// has `request.known`'s mtime and size. The same on this computer and for a paired device, whose host supplies
/// `root` from the attached tab. A UNC path, or a link to one, is refused before anything touches it, so a card never
/// makes Windows sign in to another machine; a relative path whose links lead out of the tab's folder is refused.
pub async fn file_preview(root: Option<String>, request: Value) -> FilePreview {
    crate::server::on_pool(
        move || {
            let raw = checked_path(&request["path"])?;
            let path = read_path(root.as_deref(), &request["path"])?;
            let relative = !path::is_absolute(cfg!(windows), &expand_home(raw));
            let path = real_file(root.as_deref(), &path, relative)?;
            let preview = super::preview::file_preview(&path, request.get("known"))?;
            let os_thumbnail = preview.os_thumbnail.then_some(path);
            let mut answer = serde_json::to_value(&preview).map_err(Fault::internal)?;
            answer["ok"] = true.into();
            Ok(FilePreview {
                answer,
                os_thumbnail,
            })
        },
        "Previewing a file panicked",
    )
    .await
    .and_then(|r| r)
    .unwrap_or_else(|fault| FilePreview {
        answer: preview_failure(fault),
        os_thumbnail: None,
    })
}

fn invalid_path() -> Fault {
    Fault::new("invalid_path", "Invalid path")
}

fn checked_path(target: &Value) -> Result<&str, Fault> {
    let raw = target.as_str().unwrap_or_default();
    if raw.encode_utf16().count() > 4096
        || raw.contains('\0')
        || raw.starts_with(['/', '\\']) && raw[1..].starts_with(['/', '\\'])
    {
        return Err(invalid_path());
    }
    Ok(raw)
}

/// The links one path may pass through, as POSIX's `SYMLOOP_MAX`.
const LINK_HOPS: usize = 40;

/// The file a card reads for the resolved `path`: its links followed (by hand, see [`unlinked`]), then its real
/// path, refused when the file is on another machine or, for a path given relative to the tab's folder `root`, when
/// it ends outside that folder's real path. An absolute path may name any file of this computer, as every read does.
fn real_file(root: Option<&str>, path: &str, relative: bool) -> Result<String, Fault> {
    let real = disk::realpath(&unlinked(Path::new(path), cfg!(windows))?.to_string_lossy())
        .map_err(|error| error.fault(Codes::Missing))?;
    if remote(cfg!(windows), &real.to_string_lossy()) {
        return Err(invalid_path());
    }
    if relative {
        let root = root
            .filter(|root| !root.is_empty())
            .ok_or_else(no_workspace)?;
        let real_root =
            disk::realpath(&unlinked(Path::new(root), cfg!(windows))?.to_string_lossy())
                .map_err(|_| no_workspace())?;
        if !real.starts_with(&real_root) {
            return Err(escapes_workspace());
        }
    }
    Ok(disk::spelled(&real))
}

/// A picture or video `raw` names in the tab's folder `root`, as [`real_file`] gives it: nothing given relative to
/// that folder or spelled inside it may end outside it.
pub fn media_file(root: Option<&str>, raw: &str) -> Result<String, Fault> {
    let target = Value::from(raw);
    checked_path(&target)?;
    let path = read_path(root, &target)?;
    let inside = !path::is_absolute(cfg!(windows), &expand_home(raw))
        || root.is_some_and(|root| !root.is_empty() && Path::new(&path).starts_with(root));
    real_file(root, &path, inside)
}

/// The real path of `path` when it is a file under `folder`, both as they really are.
pub fn file_under(folder: &Path, path: &str) -> Result<String, Fault> {
    real_file(folder.to_str(), path, true)
}

/// The file `target` names in `root`, a folder nothing outside of is read from: the folder and the file, both as they
/// really are. Unlike [`read_path`], a path that is not relative to it is refused, and so are a link that leads out of
/// it and a `root` that is a link itself.
pub fn confined(root: &str, target: &Value) -> Result<(String, String), Fault> {
    let raw = checked_path(target)?;
    if raw.is_empty() {
        return Err(invalid_path());
    }
    let linked = |root| std::fs::symlink_metadata(root).is_ok_and(|info| disk::linked(&info));
    if path::is_absolute(cfg!(windows), raw) || linked(root) {
        return Err(escapes_workspace());
    }
    let file = real_file(Some(root), &within(root, raw)?, true)?;
    let root = disk::realpath(root).map_err(|_| no_workspace())?;
    Ok((disk::spelled(&root), file))
}

/// The file a 3D model `model` names next to it (a texture, a buffer): its real path has to be in the folder the
/// model's own path is in, whatever links lie on the way.
fn beside(root: Option<&str>, model: &Value, side: &str) -> Result<String, Fault> {
    checked_path(model)?;
    let model = read_path(root, model)?;
    let folder = Path::new(&model).parent().ok_or_else(invalid_path)?;
    file_under(folder, side)
}

/// `path` with every link on it (a symlink, a Windows junction) followed by hand instead of by the system, so a path
/// or a link to another machine (by [`remote`]'s rule for `windows`) is refused before anything opens it: opening one
/// makes Windows sign in there. From the first part that cannot be read on, the rest is kept as written, for the read
/// to report.
fn unlinked(path: &Path, windows: bool) -> Result<PathBuf, Fault> {
    if remote(windows, &path.to_string_lossy()) {
        return Err(invalid_path());
    }
    let parts = |path: &Path| -> Vec<PathBuf> {
        path.components()
            .rev()
            .map(|part| PathBuf::from(part.as_os_str()))
            .collect()
    };
    let mut rest = parts(path);
    let mut done = PathBuf::new();
    let mut hops = 0;
    while let Some(part) = rest.pop() {
        match part.components().next() {
            Some(Component::Normal(_)) => {}
            Some(Component::ParentDir) => {
                done.pop();
                continue;
            }
            Some(Component::Prefix(_) | Component::RootDir) => {
                done.push(&part);
                continue;
            }
            Some(Component::CurDir) | None => continue,
        }
        done.push(&part);
        let Ok(meta) = std::fs::symlink_metadata(&done) else {
            done.extend(rest.iter().rev());
            break;
        };
        if !meta.file_type().is_symlink() {
            continue;
        }
        hops += 1;
        let target = std::fs::read_link(&done).map_err(|_| invalid_path())?;
        if hops > LINK_HOPS || remote(windows, &target.to_string_lossy()) {
            return Err(invalid_path());
        }
        done.pop();
        rest.extend(parts(&target));
    }
    Ok(done)
}

/// A path Windows reads on another machine (`\\server\share`, `//server/share`, `\\?\UNC\server\share`), or a
/// device or volume path this check cannot place (`\\.\…`, `\\?\Volume{…}`, a raw volume `\\?\C:`); a drive
/// path, verbatim (`\\?\C:\…`) or not, is this computer's. POSIX has no such paths.
fn remote(windows: bool, path: &str) -> bool {
    let path = path.replace('/', "\\");
    let Some(rest) = path.strip_prefix(r"\\") else {
        return false;
    };
    let drive = rest.strip_prefix(r"?\").is_some_and(
        |rest| matches!(rest.as_bytes(), [letter, b':', b'\\', ..] if letter.is_ascii_alphabetic()),
    );
    windows && !drive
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
            Self::Range { .. } => "host.fs.readRange",
            Self::Image => READ_IMAGE,
        }
    }

    pub fn failure(self, fault: Fault) -> Value {
        let mut value = match self {
            Self::List => json!({"entries":[], "truncated":false}),
            Self::Text => json!({"content":"", "binary":false, "size":0, "truncated":false}),
            Self::Stat => json!({"mtimeMs":0,"size":0}),
            Self::Image => json!({"dataUrl":null,"mime":null,"size":0}),
            Self::Binary | Self::Range { .. } => {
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
        profile: Option<&Path>,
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
                return image_url(root, profile, payload, false).map(|image| (image, None));
            }
            Self::Binary => read::read_binary(&read::BinaryParams {
                path: target()?,
                max_bytes: max_bytes(),
                cap: binary_cap as f64,
            })?,
            Self::Range { offset, length } => read::read_range(&read::RangeParams {
                path: match payload.get("beside") {
                    Some(model) => beside(root, model, &target()?)?,
                    None => target()?,
                },
                offset,
                length: Some(length.into()),
                cap: length as f64,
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
            Self::Binary | Self::Range { .. } => {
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
                let op = match range {
                    Some((offset, length)) => Self::Range { offset, length },
                    None => Self::Binary,
                };
                let (mut result, bytes) = op.run(root.as_deref(), None, &payload, "", PEER_MAX)?;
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
        profile: Option<PathBuf>,
        payload: Value,
        locale: String,
    ) -> (Value, Option<Vec<u8>>) {
        match crate::server::on_pool(
            move || {
                self.run(
                    root.as_deref(),
                    profile.as_deref(),
                    &payload,
                    &locale,
                    BINARY_MAX,
                )
            },
            "Workspace read panicked",
        )
        .await
        .and_then(|r| r)
        {
            Ok(reply) => reply,
            Err(fault) => (
                self.failure(fault),
                matches!(self, Self::Binary | Self::Range { .. }).then(Vec::new),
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
    async fn extensionless_images_use_their_signature_locally_and_on_a_peer() {
        let dir = tempfile::tempdir().unwrap();
        let root = Some(dir.path().join("tab").to_string_lossy().into_owned());
        let profile = dir.path().join("Application Support/momo");
        let store = profile.join("agent-attachments");
        std::fs::create_dir_all(&store).unwrap();
        let cases: &[(&[u8], &str)] = &[
            (b"\x89PNG\r\n\x1a\n", "image/png"),
            (b"\xff\xd8\xff", "image/jpeg"),
            (b"RIFF\x04\0\0\0WEBP", "image/webp"),
            (b"GIF89a", "image/gif"),
        ];
        for &(bytes, mime) in cases {
            let file = store.join(crate::sha256_hex(bytes));
            std::fs::write(&file, bytes).unwrap();
            let request = json!({"path":file});
            let (local, _) = Read::Image
                .local(
                    root.clone(),
                    Some(profile.clone()),
                    request.clone(),
                    String::new(),
                )
                .await;
            assert_eq!(local["mime"], mime, "{local}");
            assert_eq!(
                local["dataUrl"],
                format!(
                    "data:{mime};base64,{}",
                    base64::engine::general_purpose::STANDARD.encode(bytes)
                )
            );
            let peer = peer_image(root.clone(), Some(profile.clone()), request).await;
            assert_eq!(peer, local);
        }
    }

    #[test]
    fn snapshot_reads_require_a_host_profile_a_digest_and_the_matching_regular_file() {
        let home = tempfile::tempdir().unwrap();
        let profile = home.path().join("profile");
        let store = profile.join(IMAGE_SNAPSHOTS);
        std::fs::create_dir_all(&store).unwrap();
        let png = crate::fs::picture::pixel_png();
        let digest = crate::sha256_hex(&png);
        let name = format!("{IMAGE_REFERENCE}{digest}");
        let file = store.join(&digest);
        std::fs::write(&file, &png).unwrap();
        let read = |path: &str, peer| {
            image_url(
                None,
                Some(&profile),
                &json!({"path":path,"shown":true}),
                peer,
            )
        };
        for peer in [false, true] {
            assert_eq!(read(&name, peer).unwrap()["mime"], "image/png");
            assert!(image_url(None, None, &json!({"path":name,"userData":profile}), peer).is_err());
            for bad in [
                String::new(),
                digest.to_uppercase(),
                format!("../{digest}"),
                format!("{digest}/.."),
                format!("{digest}.png"),
                "0".repeat(63),
                "g".repeat(64),
                "0".repeat(65),
            ] {
                assert!(
                    read(&format!("{IMAGE_REFERENCE}{bad}"), peer).is_err(),
                    "{bad}"
                );
            }
        }
        std::fs::write(&file, b"\x89PNG\r\n\x1a\nchanged").unwrap();
        for peer in [false, true] {
            assert_eq!(read(&name, peer).unwrap_err().code, "unsupported_image");
        }
        std::fs::remove_file(&file).unwrap();
        let other = home.path().join("other.png");
        std::fs::write(&other, png).unwrap();
        if disk::test_symlink(&other, &file) {
            for peer in [false, true] {
                assert!(read(&name, peer).is_err());
            }
        }
    }

    #[test]
    fn suffixless_images_stay_in_the_tab_or_its_hosts_attachment_store() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("profile");
        let store = profile.join("agent-attachments");
        let tab = dir.path().join("tab");
        std::fs::create_dir_all(&store).unwrap();
        std::fs::create_dir(&tab).unwrap();
        let png = b"\x89PNG\r\n\x1a\n";
        let hash = crate::sha256_hex(png);
        let outside = dir.path().join("agent-attachments").join(&hash);
        std::fs::create_dir(outside.parent().unwrap()).unwrap();
        std::fs::write(&outside, png).unwrap();
        std::fs::write(tab.join("preview"), png).unwrap();
        std::fs::write(store.join("not-a-hash"), png).unwrap();
        let read = |file: &Path, peer| {
            let request = json!({"path":file, "userData":dir.path(), "cwd":dir.path()});
            image_url(tab.to_str(), Some(&profile), &request, peer)
        };
        for peer in [false, true] {
            assert_eq!(
                read(Path::new("preview"), peer).unwrap()["mime"],
                "image/png"
            );
            for file in [
                &outside,
                &store.join("not-a-hash"),
                &tab.join("../agent-attachments").join(&hash),
            ] {
                assert!(read(file, peer).is_err(), "{}", file.display());
            }
            for bytes in [
                b"<svg onload='alert(1)'/>".as_slice(),
                b"<?xml?><svg/>",
                b"<html>hi",
                b"%PDF-1.5",
                b"\x89PNG",
            ] {
                let file = store.join(crate::sha256_hex(bytes));
                std::fs::write(&file, bytes).unwrap();
                assert_eq!(read(&file, peer).unwrap_err().code, "unsupported_image");
            }
        }
        for link in [tab.join("link"), store.join(&hash)] {
            if disk::test_symlink(&outside, &link) {
                for peer in [false, true] {
                    assert!(read(&link, peer).is_err());
                }
            }
        }
        std::fs::remove_dir_all(&store).unwrap();
        if disk::test_symlink(outside.parent().unwrap(), &store) {
            for peer in [false, true] {
                assert!(read(&store.join(&hash), peer).is_err());
            }
        }
    }

    #[tokio::test]
    async fn paired_images_check_paths_and_the_link_limit_before_reading_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let root = Some(dir.path().to_string_lossy().into_owned());
        for path in ["//other/shot.png", "shot.txt", "../outside.png"] {
            let reply = peer_image(root.clone(), None, json!({"path":path})).await;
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
        let reply = peer_image(root, None, json!({"path":file})).await;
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
                .local(root.clone(), None, json!({"path":path}), String::new())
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
                .local(root.clone(), None, json!({"path":outside}), String::new())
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
        // The same file is available one part at a time over the existing download wire.
        let tail = Read::peer_binary(
            root.clone(),
            json!({"path":"models/large.glb"}),
            Some((11 * 1024 * 1024, 1)),
        )
        .await;
        assert_eq!(tail["ok"], true);
        assert_eq!(tail["data"], "AA==");
        assert_eq!(tail["truncated"], false);
        let peer = Read::peer_binary(root, json!({"path":large}), None).await;
        assert_eq!(peer["ok"], false);
        assert_eq!(peer["code"], "file_too_large");
        assert_eq!(peer["mime"], "model/gltf-binary");
        assert_eq!(peer["size"], 11 * 1024 * 1024 + 1);
        assert_eq!(peer["data"], "");
    }

    /// The attachment card's read: inside the tab's folder for a relative path, any absolute path as the viewer's
    /// read takes it, never a UNC path, and with the wire's failure shape.
    #[tokio::test]
    async fn a_file_preview_resolves_like_a_read_and_refuses_a_unc_path() {
        let dir = tempfile::tempdir().unwrap();
        let root = Some(dir.path().to_string_lossy().into_owned());
        std::fs::write(dir.path().join("deck.pptx"), b"PK\x03\x04 damaged").unwrap();
        let local = file_preview(root.clone(), json!({"path":"deck.pptx"})).await;
        assert_eq!(local.answer["ok"], true, "{}", local.answer);
        assert_eq!(local.answer["size"], 12);
        assert!(local.answer["mtimeMs"].as_f64().unwrap() > 0.0);
        assert_eq!(
            local.answer["mime"],
            "application/vnd.openxmlformats-officedocument.presentationml.presentation"
        );
        assert!(local.answer.get("osThumbnail").is_none());
        let real = disk::spelled(&dir.path().join("deck.pptx").canonicalize().unwrap());
        assert_eq!(local.os_thumbnail.as_deref(), Some(real.as_str()));
        let absolute = dir.path().join("deck.pptx");
        let known = json!({"path":absolute,"known":{"mtimeMs":local.answer["mtimeMs"],"size":12}});
        let again = file_preview(None, known).await;
        assert_eq!(again.answer["unchanged"], true);
        assert!(again.os_thumbnail.is_none());

        for (path, code) in [
            ("//server/share/deck.pptx", "invalid_path"),
            (r"\\server\share\deck.pptx", "invalid_path"),
            ("deck\0.pptx", "invalid_path"),
            ("../outside.pptx", "path_escapes_workspace"),
            ("missing.pptx", "file_not_found"),
            ("", "invalid_path"),
        ] {
            let refused = file_preview(root.clone(), json!({"path":path})).await;
            assert_eq!(refused.answer["ok"], false, "{path}");
            assert_eq!(refused.answer["code"], code, "{path}");
            assert_eq!(refused.answer["size"], 0);
            assert_eq!(refused.answer["mtimeMs"], 0);
            assert!(refused.os_thumbnail.is_none());
        }
        let relative = file_preview(None, json!({"path":"deck.pptx"})).await;
        assert_eq!(relative.answer["code"], "no_workspace");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_relative_preview_path_cannot_leave_the_folder_through_a_link() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let (folder, outside) = (dir.path().join("ws"), dir.path().join("outside"));
        std::fs::create_dir_all(folder.join("docs")).unwrap();
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(folder.join("docs/deck.pptx"), b"PK\x03\x04 inside").unwrap();
        std::fs::write(outside.join("secret.pptx"), b"PK\x03\x04 secret").unwrap();
        symlink(outside.join("secret.pptx"), folder.join("link.pptx")).unwrap();
        symlink(&outside, folder.join("away")).unwrap();
        symlink("away", folder.join("hop")).unwrap();
        symlink("../../outside/secret.pptx", folder.join("docs/up.pptx")).unwrap();
        symlink("docs/deck.pptx", folder.join("inner.pptx")).unwrap();
        symlink("loop", folder.join("loop")).unwrap();
        let root = Some(folder.to_string_lossy().into_owned());
        let size = |reply: &FilePreview| reply.answer["size"].as_u64();

        for (path, code) in [
            ("link.pptx", "path_escapes_workspace"),
            ("away/secret.pptx", "path_escapes_workspace"),
            ("hop/secret.pptx", "path_escapes_workspace"),
            ("docs/up.pptx", "path_escapes_workspace"),
            ("docs/../link.pptx", "path_escapes_workspace"),
            ("loop", "invalid_path"),
        ] {
            let refused = file_preview(root.clone(), json!({"path":path})).await;
            assert_eq!(refused.answer["ok"], false, "{path}");
            assert_eq!(refused.answer["code"], code, "{path}");
            assert!(refused.os_thumbnail.is_none(), "{path}");
        }

        // A link that stays inside reads its target; an absolute path may still name any file, link or not.
        let inner = file_preview(root.clone(), json!({"path":"inner.pptx"})).await;
        assert_eq!(
            (inner.answer["ok"].as_bool(), size(&inner)),
            (Some(true), Some(11))
        );
        let real = disk::spelled(&folder.join("docs/deck.pptx").canonicalize().unwrap());
        assert_eq!(inner.os_thumbnail.as_deref(), Some(real.as_str()));
        for absolute in [outside.join("secret.pptx"), folder.join("link.pptx")] {
            let reply = file_preview(root.clone(), json!({"path":absolute})).await;
            assert_eq!(
                (reply.answer["ok"].as_bool(), size(&reply)),
                (Some(true), Some(11))
            );
        }

        // The folder itself may sit behind a link: both sides are compared as they really are.
        symlink(&folder, dir.path().join("alias")).unwrap();
        let alias = Some(dir.path().join("alias").to_string_lossy().into_owned());
        let reply = file_preview(alias.clone(), json!({"path":"docs/deck.pptx"})).await;
        assert_eq!(reply.answer["ok"], true, "{}", reply.answer);
        let reply = file_preview(alias, json!({"path":"link.pptx"})).await;
        assert_eq!(reply.answer["code"], "path_escapes_workspace");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_another_machine_is_refused_before_it_is_followed() {
        let dir = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(r"\\server\share\deck.pptx", dir.path().join("share.pptx"))
            .unwrap();
        let link = dir.path().join("share.pptx");
        // POSIX reads that target as a file name; Windows would sign in to `server` to open it.
        assert!(unlinked(&link, false).is_ok());
        assert_eq!(unlinked(&link, true).unwrap_err().code, "invalid_path");
        // A path that is itself on another machine (a tab's folder, a home) is refused before any part is read.
        for path in [r"\\server\share\deck.pptx", "//server/share/deck.pptx"] {
            assert_eq!(
                unlinked(Path::new(path), true).unwrap_err().code,
                "invalid_path",
                "{path}"
            );
        }
    }

    #[test]
    fn remote_paths_are_told_apart_from_this_computers() {
        for path in [
            r"\\server\share\deck.pptx",
            "//server/share/deck.pptx",
            r"\\?\UNC\server\share\deck.pptx",
            r"\\.\pipe\name",
            r"\\?\Volume{0}\deck.pptx",
            r"\\?\C:",
        ] {
            assert!(remote(true, path), "{path}");
            assert!(!remote(false, path), "{path}");
        }
        for path in [
            r"C:\Users\me\deck.pptx",
            r"\\?\C:\Users\me\deck.pptx",
            r"\Users\me\deck.pptx",
            "deck.pptx",
            "/Users/me/deck.pptx",
        ] {
            assert!(!remote(true, path), "{path}");
        }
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
