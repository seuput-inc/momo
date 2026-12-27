//! Workspace reads. Only requested file contents travel as a reply's binary tail.

use std::io::{Seek, SeekFrom};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::error::Codes;
use super::media_cache::{MediaCache, Source};
use super::picture::{self, Picture};
use super::{disk, mime};
use crate::server::{Fault, Reply};

const READ_DEFAULT_MAX_BYTES: f64 = 200_000.0;
const READ_MAX_BYTES_CAP: f64 = 2_000_000.0;
/// Markdown images become data URLs in the renderer; bound the bytes.
const IMAGE_MAX_BYTES: u64 = 25_000_000;
/// A picture that is only shown is read whole to make its small copy, one at a time (`picture.rs`).
const SHOWN_MAX_BYTES: u64 = 256 * 1024 * 1024;

fn not_a_file() -> Fault {
    Fault::new("not_a_file", "Not a file")
}

/// A file's first `len` bytes (fewer when it is shorter).
fn read_head(file: &mut std::fs::File, len: u64, codes: Codes) -> Result<Vec<u8>, Fault> {
    let mut bytes = vec![0; len as usize];
    let read = disk::read_into(file, &mut bytes).map_err(|error| error.fault(codes))?;
    bytes.truncate(read);
    Ok(bytes)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextParams {
    pub(super) path: String,
    pub(super) max_bytes: Option<Value>,
}

#[derive(Serialize)]
struct Text {
    content: String,
    truncated: bool,
    binary: bool,
    size: u64,
    /// SHA-256 of the whole file's bytes when the read holds all of them: the version an edit is saved against
    /// (`fs.mutate` `write` `expectedVersion`).
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    /// The whole file was read but its bytes are not UTF-8: `content` decoded them with U+FFFD, so writing it back
    /// would replace them (an EUC-KR or Latin-1 file). The editor keeps such a file read-only (F01).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    lossy: bool,
}

/// A text file up to `maxBytes`; a NUL in the read region means binary, and the content comes back empty. A
/// character the cap cuts decodes as U+FFFD, as node's `toString("utf8")` decodes it.
pub fn read_text(params: &TextParams) -> Result<Reply, Fault> {
    let max = super::clamp_int(
        params.max_bytes.as_ref(),
        1.0,
        READ_MAX_BYTES_CAP,
        READ_DEFAULT_MAX_BYTES,
    ) as u64;
    let fail = |error: super::error::NodeError| error.fault(Codes::None);
    let meta = disk::stat(&params.path).map_err(fail)?;
    if !meta.is_file() {
        return Err(not_a_file());
    }
    let mut file = disk::open(&params.path).map_err(fail)?;
    let bytes = read_head(&mut file, meta.len().min(max + 1), Codes::None)?;
    if bytes.contains(&0) {
        return Reply::json(&Text {
            content: String::new(),
            truncated: false,
            binary: true,
            size: meta.len(),
            version: None,
            lossy: false,
        });
    }
    let shown = &bytes[..bytes.len().min(max as usize)];
    let truncated = meta.len() > max;
    Reply::json(&Text {
        content: String::from_utf8_lossy(shown).into_owned(),
        truncated,
        binary: false,
        size: meta.len(),
        version: (!truncated).then(|| crate::sha256_hex(shown)),
        lossy: !truncated && std::str::from_utf8(shown).is_err(),
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BinaryParams {
    pub(super) path: String,
    pub(super) max_bytes: Option<Value>,
    /// Whole files up to this many bytes (the local or the paired-host cap).
    pub(super) cap: f64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Binary {
    size: u64,
    truncated: bool,
    mime: &'static str,
    too_large: bool,
}

/// The viewer's read: a whole file up to `cap`; over it, `tooLarge` with its MIME. A `maxBytes` below the cap asks
/// for a prefix instead (the hex view).
pub fn read_binary(params: &BinaryParams) -> Result<Reply, Fault> {
    let cap = params.cap;
    let prefix = match params.max_bytes.as_ref().and_then(Value::as_f64) {
        Some(max) if max < cap => Some(super::clamp_int(params.max_bytes.as_ref(), 1.0, cap, cap)),
        _ => None,
    };
    let fail = |error: super::error::NodeError| error.fault(Codes::Missing);
    let meta = disk::stat(&params.path).map_err(fail)?;
    if !meta.is_file() {
        return Err(not_a_file());
    }
    let size = meta.len();
    let mut file = disk::open(&params.path).map_err(fail)?;
    if prefix.is_none() && size as f64 > cap {
        let mut head = [0; mime::HEAD_BYTES];
        let len = size.min(head.len() as u64) as usize;
        let n = disk::read_into(&mut file, &mut head[..len]).map_err(fail)?;
        return Reply::json(&Binary {
            mime: mime::viewer(&head[..n], &params.path),
            size,
            truncated: false,
            too_large: true,
        });
    }
    let length = match prefix {
        None => size,
        Some(prefix) => size.min(prefix as u64),
    };
    let data = read_head(&mut file, length, Codes::Missing)?;
    Ok(Reply::json(&Binary {
        mime: mime::viewer(&data, &params.path),
        size,
        truncated: size > length,
        too_large: false,
    })?
    .with_bin(data))
}

#[derive(Deserialize)]
pub struct RangeParams {
    pub(super) path: String,
    /// A safe non-negative integer (main checked it).
    pub(super) offset: u64,
    pub(super) length: Option<Value>,
    /// The most one slice carries.
    pub(super) cap: f64,
}

#[derive(Serialize)]
struct Range {
    mime: &'static str,
    size: u64,
    #[serde(rename = "mtimeMs")]
    mtime_ms: f64,
    truncated: bool,
}

/// One slice of a file for a download in parts. An offset at or past the end answers no bytes with the file's size;
/// `truncated` says bytes remain past the slice.
pub fn read_range(params: &RangeParams) -> Result<Reply, Fault> {
    let length = super::clamp_int(params.length.as_ref(), 0.0, params.cap, 0.0) as u64;
    let fail = |error: super::error::NodeError| error.fault(Codes::Missing);
    let meta = disk::stat(&params.path).map_err(fail)?;
    if !meta.is_file() {
        return Err(not_a_file());
    }
    let size = meta.len();
    let want = length.min(size.saturating_sub(params.offset));
    let mut file = disk::open(&params.path).map_err(fail)?;
    let mut data = vec![0; want as usize];
    let mut read = 0;
    if want > 0 {
        file.seek(SeekFrom::Start(params.offset)).map_err(|error| {
            super::error::NodeError::new(&error, "read", None).fault(Codes::Missing)
        })?;
        read = disk::read_into(&mut file, &mut data).map_err(fail)?;
    }
    data.truncate(read);
    Ok(Reply::json(&Range {
        mime: mime::viewer(if params.offset == 0 { &data } else { &[] }, &params.path),
        size,
        mtime_ms: disk::mtime_ms(&meta),
        truncated: params.offset + (read as u64) < size,
    })?
    .with_bin(data))
}

#[derive(Deserialize)]
pub struct ImageParams {
    pub(super) path: String,
    /// Only the host's content-addressed picture store sets this.
    #[serde(skip)]
    pub(super) digest: Option<String>,
    /// The caller's copy (`{ mtimeMs, size }`): while the file still has both, no bytes come.
    pub(super) known: Option<Value>,
    /// A transport can lower the limit before the file is opened.
    #[serde(skip)]
    pub(super) cap: Option<u64>,
    /// The caller only shows the picture: a large one comes as a small copy, made once and kept here.
    #[serde(skip)]
    pub(super) shown: Option<Shown>,
}

#[derive(Clone, Debug)]
pub struct Shown(pub(super) Option<MediaCache>);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Image {
    mime: Option<&'static str>,
    size: u64,
    mtime_ms: f64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    unchanged: bool,
    /// The bytes are a small copy; the picture itself is `width`×`height` and `size` bytes.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    reduced: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    height: Option<u32>,
}

/// The small copy of the picture at `path` with the picture's own size, from the cache or drawn now; None when it
/// is small already or this build cannot draw one.
fn shown(
    path: &str,
    size: u64,
    mtime_ms: f64,
    cache: Option<&MediaCache>,
    verified: Option<&[u8]>,
) -> Option<Picture> {
    const MADE: &str = "shown";
    let source = Source {
        path,
        size,
        mtime_ms,
    };
    if let Some(kept) = cache.and_then(|cache| cache.picture(source, MADE)) {
        return Some(kept);
    }
    let read;
    let bytes = match verified {
        Some(bytes) => bytes,
        None => {
            read = std::fs::read(path).ok()?;
            &read
        }
    };
    let (width, height) = picture::dimensions(bytes)?;
    let copy = Picture {
        width,
        height,
        ..picture::shrink(bytes, picture::SHOWN)?
    };
    if let Some(cache) = cache {
        cache.put_picture(source, MADE, &copy);
    }
    Some(copy)
}

/// A markdown image: only signature-checked bytes are sent, never a type inferred from a suffix.
pub fn read_image(params: &ImageParams, requested: Option<&str>) -> Result<Reply, Fault> {
    let fail = |error: super::error::NodeError| error.fault(Codes::None);
    let meta = disk::stat(&params.path).map_err(fail)?;
    if !meta.is_file() {
        return Err(not_a_file());
    }
    let size = meta.len();
    let too_large = || Fault::new("image_too_large", "Image too large");
    let whole = size <= params.cap.unwrap_or(IMAGE_MAX_BYTES).min(IMAGE_MAX_BYTES);
    if !whole && (params.digest.is_some() || params.shown.is_none() || size > SHOWN_MAX_BYTES) {
        return Err(too_large());
    }
    let mtime_ms = disk::mtime_ms(&meta);
    let known = |key: &str| {
        params
            .known
            .as_ref()
            .and_then(|known| known.get(key)?.as_f64())
    };
    if known("mtimeMs") == Some(mtime_ms) && known("size") == Some(size as f64) {
        return Reply::json(&Image {
            mime: None,
            size,
            mtime_ms,
            unchanged: true,
            reduced: false,
            width: None,
            height: None,
        });
    }
    let read = || {
        let mut file = disk::open(&params.path).map_err(fail)?;
        // As for Node's buffer, a file that shrank after stat reads as zeros past its end.
        let mut body = vec![0; size as usize];
        disk::read_into(&mut file, &mut body).map_err(fail)?;
        Ok::<_, Fault>(body)
    };
    let verified = if let Some(digest) = &params.digest {
        let bytes = read()?;
        if crate::sha256_hex(&bytes) != *digest {
            return Err(Fault::new(
                "unsupported_image",
                "The saved image has changed",
            ));
        }
        Some(bytes)
    } else {
        None
    };
    if let Some(Shown(cache)) = &params.shown
        && size > picture::SHOWN.bytes as u64
        && let Some(copy) = shown(
            &params.path,
            size,
            mtime_ms,
            cache.as_ref(),
            verified.as_deref(),
        )
    {
        return Ok(Reply::json(&Image {
            mime: Some(copy.mime),
            size,
            mtime_ms,
            unchanged: false,
            reduced: true,
            width: Some(copy.width),
            height: Some(copy.height),
        })?
        .with_bin(copy.bytes));
    }
    if !whole {
        return Err(too_large());
    }
    let body = verified.map_or_else(read, Ok)?;
    let mime = mime::image(&body)
        // Only an explicit SVG may use the XML prolog fallback, even through a link.
        .filter(|&kind| {
            kind != "image/svg+xml" || mime::viewer(&[], requested.unwrap_or(&params.path)) == kind
        })
        .ok_or_else(|| Fault::new("unsupported_image", "Not a supported image"))?;
    Ok(Reply::json(&Image {
        mime: Some(mime),
        size,
        mtime_ms,
        unchanged: false,
        reduced: false,
        width: None,
        height: None,
    })?
    .with_bin(body))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaParams {
    pub(super) path: String,
    /// The web blob picker rejects a large file before opening it. Streamed media has no such limit.
    pub(super) web_blob_max_bytes: Option<u64>,
}

#[derive(Serialize)]
struct Media {
    mime: &'static str,
    size: u64,
}

/// What a page may play or draw from a stream.
pub fn streamed(mime: &str) -> bool {
    mime.starts_with("audio/")
        || mime.starts_with("video/")
        || (mime.starts_with("image/") && mime != "image/svg+xml")
}

/// The workspace stream accepts audio, video and pictures a page draws (never SVG, which is a document). The web blob picker serves any regular file under its cap.
pub fn resolve_media(params: &MediaParams) -> Result<Reply, Fault> {
    let missing = || Fault::new("file_not_found", "File not found");
    let web = params.web_blob_max_bytes.is_some();
    let meta = disk::stat(&params.path).map_err(|error| {
        if web {
            missing()
        } else {
            error.fault(Codes::Missing)
        }
    })?;
    if !meta.is_file() {
        return Err(if web { missing() } else { not_a_file() });
    }
    if params
        .web_blob_max_bytes
        .is_some_and(|cap| meta.len() > cap)
    {
        return Err(Fault::new("file_too_large", "File too large"));
    }
    let codes = if web { Codes::None } else { Codes::Missing };
    let mut file = disk::open(&params.path).map_err(|error| error.fault(codes))?;
    let mut head = [0; mime::HEAD_BYTES];
    let len = meta.len().min(head.len() as u64) as usize;
    let n = disk::read_into(&mut file, &mut head[..len]).map_err(|error| error.fault(codes))?;
    // The web picker's fixed buffer kept its zero suffix if the file shrank after stat.
    let mime = mime::viewer(&head[..if web { len } else { n }], &params.path);
    if !web && !streamed(mime) {
        return Err(Fault::new(
            "unsupported",
            format!("Not audio, video or a picture ({mime})"),
        ));
    }
    Reply::json(&Media {
        size: meta.len(),
        mime,
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Stat {
    file: bool,
    directory: bool,
    size: u64,
    mtime_ms: f64,
}

#[derive(Deserialize)]
pub struct PathParams {
    pub(super) path: String,
}

/// The path's kind, size and mtime (node's double), following links.
pub fn stat(params: &PathParams) -> Result<Reply, Fault> {
    let meta = disk::stat(&params.path).map_err(|error| error.fault(Codes::Fs))?;
    Reply::json(&Stat {
        file: meta.is_file(),
        directory: meta.is_dir(),
        size: meta.len(),
        mtime_ms: disk::mtime_ms(&meta),
    })
}

/// The cwd a paired device opens or restarts. Stat the supplied path before resolving any `..`.
pub(super) fn directory(params: &PathParams) -> Result<Reply, Fault> {
    let path = &params.path;
    let meta = disk::stat(path)
        .map_err(|_| Fault::new("file_not_found", format!("Directory not found: {path}")))?;
    if !meta.is_dir() {
        return Err(Fault::new(
            "not_a_directory",
            format!("Not a directory: {path}"),
        ));
    }
    #[cfg(unix)]
    if let Some(resolved) = node_cwd(path) {
        return Reply::json(&resolved.to_string_lossy());
    }
    Reply::json(path)
}

/// Node's realpathSync folds `..` before following links, including in each link's target.
/// The kernel's canonicalize follows the link first and can return a different project.
#[cfg(unix)]
fn node_cwd(path: &str) -> Option<std::path::PathBuf> {
    use crate::git::read::resolve;
    use std::collections::{HashMap, HashSet, hash_map::Entry};
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    use std::path::{Component, Path, PathBuf};

    let mut path = PathBuf::from(resolve("/", std::path::absolute(path).ok()?.to_str()?));
    let mut out = PathBuf::new();
    let mut links: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut hard = HashSet::new();
    let mut targets = HashMap::new();
    let mut pipe_or_socket = false;
    'walk: loop {
        let mut parts = path.components();
        while let Some(part) = parts.next() {
            out.push(part);
            if part == Component::RootDir {
                continue;
            }
            if hard.contains(&out) {
                // realpathSync stops on reaching a known prefix after a link to a pipe or socket.
                if pipe_or_socket {
                    let tails = links.iter().rev().map(|(_, tail)| tail.as_path());
                    for tail in std::iter::once(parts.as_path()).chain(tails) {
                        if !tail.as_os_str().is_empty() {
                            out.push(tail);
                        }
                    }
                    return Some(out);
                }
                continue;
            }
            let meta = std::fs::symlink_metadata(&out).ok()?;
            if !meta.is_symlink() {
                if !targets.is_empty() {
                    hard.insert(out.clone());
                }
                continue;
            }
            if links.iter().any(|(link, _)| *link == out) {
                return None;
            }
            if targets.is_empty() {
                hard.extend(out.ancestors().skip(1).map(Path::to_path_buf));
            }
            let target = match targets.entry((meta.dev(), meta.ino())) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => {
                    let kind = std::fs::metadata(&out).ok()?.file_type();
                    pipe_or_socket = kind.is_fifo() || kind.is_socket();
                    entry.insert(std::fs::read_link(&out).ok()?)
                }
            };
            let next = resolve(out.parent()?.to_str()?, &target.to_string_lossy());
            links.push((std::mem::take(&mut out), parts.as_path().to_owned()));
            path = next.into();
            continue 'walk;
        }
        let Some((_, tail)) = links.pop() else {
            return Some(out);
        };
        path = tail;
    }
}

#[cfg(test)]
mod tests {
    /// Byte strings and what node's `Buffer.toString("utf8")` made of them (code points), captured from node 24.
    const NODE_DECODED: &[(&[u8], &[u32])] = &[
        (&[0x68, 0x69], &[0x68, 0x69]),
        (&[0xe2, 0x9c], &[0xfffd]),
        (&[0xe2, 0x9c, 0x93], &[0x2713]),
        (&[0xf0, 0x9f, 0x98], &[0xfffd]),
        (&[0xf0, 0x9f, 0x98, 0x80], &[0x1f600]),
        (&[0xc3], &[0xfffd]),
        (&[0x80], &[0xfffd]),
        (&[0xff, 0xfe], &[0xfffd, 0xfffd]),
        (&[0xed, 0xa0, 0x80], &[0xfffd, 0xfffd, 0xfffd]),
        (&[0xf4, 0x90, 0x80, 0x80], &[0xfffd, 0xfffd, 0xfffd, 0xfffd]),
        (&[0xe0, 0x80, 0x80], &[0xfffd, 0xfffd, 0xfffd]),
        (&[0xc0, 0xaf], &[0xfffd, 0xfffd]),
        (&[0xef, 0xbb, 0xbf, 0x61], &[0xfeff, 0x61]),
        (&[0x61, 0xf0, 0x9f, 0x61], &[0x61, 0xfffd, 0x61]),
        (&[0xf0, 0x80, 0x80], &[0xfffd, 0xfffd, 0xfffd]),
        (&[0xe1, 0x80, 0x41], &[0xfffd, 0x41]),
    ];

    #[test]
    fn a_whole_text_that_is_not_utf8_says_its_content_is_not_its_bytes() {
        // F01: an EUC-KR file read as text came back as U+FFFD, and saving an edit of it replaced every Korean byte.
        let dir = tempfile::tempdir().unwrap();
        let read = |name: &str, bytes: &[u8]| {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            let params = super::TextParams {
                path: path.to_str().unwrap().to_owned(),
                max_bytes: None,
            };
            let reply = super::read_text(&params).unwrap();
            serde_json::from_str::<serde_json::Value>(reply.result.get()).unwrap()
        };
        // "한글" in EUC-KR.
        let korean = read("euc-kr.txt", &[0xc7, 0xd1, 0xb1, 0xdb, 0x0a]);
        assert_eq!(korean["lossy"], true);
        let utf8 = read("utf-8.txt", "한글\r\n".as_bytes());
        assert_eq!(utf8.get("lossy"), None);
        assert_eq!(utf8["content"], "한글\r\n");
    }

    #[test]
    fn decodes_a_cut_or_broken_text_as_node_does() {
        for (bytes, expected) in NODE_DECODED {
            let decoded: Vec<u32> = String::from_utf8_lossy(bytes)
                .chars()
                .map(u32::from)
                .collect();
            assert_eq!(&decoded, expected, "{bytes:x?}");
        }
    }
}
