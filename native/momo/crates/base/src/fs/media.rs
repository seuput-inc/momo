//! `momo-media://` (was `src/main/media-stream.ts`): audio and video for the page's players, streamed from disk with
//! HTTP range requests so a long recording seeks and plays without its bytes crossing IPC or sitting in a blob.
//!
//! A URL is a capability, never a path: `fs:media-stream` asks the core to resolve the file exactly like `fs:read-binary`
//! (the tab's workspace, `resolveWorkspaceMedia`, audio or video only), and this registry hands the page
//! `momo-media://stream/<token>` for it, a keyed hash nobody can guess. `fs.media.open` answers only registered tokens, so model text can
//! never name a file here; the shell (desktop) and main's web host stream the file range it names. Tokens die when
//! their page releases them or the pool closes the window.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::ipc::IpcContext;
use crate::relock::Relock;
use crate::server::{Fault, Reply};

pub const URL_PREFIX: &str = "momo-media://stream/";

/// A file on a paired host, as the window that asked for it names it. The core reads its bytes part by part.
#[derive(Debug, PartialEq, Eq)]
pub struct PeerFile {
    pub device: String,
    pub tab: String,
    pub window: i64,
    pub path: String,
    pub size: u64,
    /// When the file changed there (`mtimeMs`, its bits); none from an older host.
    pub modified: Option<u64>,
}

#[derive(Clone)]
enum Origin {
    Disk(String),
    Peer(Arc<PeerFile>),
}

struct Entry {
    origin: Origin,
    mime: String,
    owner: i64,
    /// How many times the page asked for it and has not let go.
    held: usize,
}

static STREAMS: LazyLock<Mutex<HashMap<String, Entry>>> = LazyLock::new(Mutex::default);

/// The page a stream belongs to: its webContents id (a paired page's window id), as main's caller names it.
pub fn owner(ctx: &IpcContext) -> i64 {
    ctx.caller.window.unwrap_or(0)
}

/// What makes addresses unguessable, drawn once a process.
fn secret() -> Result<&'static [u8; 32], Fault> {
    static SECRET: OnceLock<[u8; 32]> = OnceLock::new();
    if let Some(secret) = SECRET.get() {
        return Ok(secret);
    }
    let mut drawn = [0u8; 32];
    crate::sys::random(&mut drawn).map_err(Fault::io)?;
    Ok(SECRET.get_or_init(|| drawn))
}

/// The same page gets the same address for the same file until the file changes. WebKit keeps what it decoded behind
/// an address for a while, so a fresh one each time held another 45 MB for every look at a 4K screenshot, and read a
/// paired computer's again. A file whose version is not known gets a fresh one.
fn token(origin: &Origin, owner: i64) -> Result<String, Fault> {
    let named = match origin {
        Origin::Disk(path) => super::disk::stat(path).ok().map(|meta| {
            let modified = super::disk::mtime_ms(&meta).to_bits();
            json!([owner, path, meta.len(), modified])
        }),
        Origin::Peer(file) => file.modified.map(|modified| {
            json!([
                owner,
                file.path,
                file.size,
                modified,
                file.device,
                file.tab,
                file.window
            ])
        }),
    };
    let mut hash = Sha256::new();
    hash.update(secret()?);
    match named {
        Some(named) => hash.update(named.to_string()),
        None => {
            let mut fresh = [0u8; 32];
            crate::sys::random(&mut fresh).map_err(Fault::io)?;
            hash.update(fresh);
        }
    }
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&hash.finalize()[..24]))
}

/// Main's `mediaStream` answer as the page gets it: a resolved `{ok: true, abs, mime, size}` becomes a URL owned
/// by `owner` (the path stays here); a refusal passes unchanged.
pub fn register(mut answer: Value, owner: i64) -> Result<Value, Fault> {
    if answer["ok"] != true {
        return Ok(answer);
    }
    let resolved = answer.as_object_mut().expect("an ok answer is an object");
    let (Some(Value::String(path)), Some(mime)) = (
        resolved.remove("abs"),
        resolved
            .get("mime")
            .and_then(Value::as_str)
            .map(String::from),
    ) else {
        return Err(Fault::new("internal", "main resolved no media file"));
    };
    let url = add(Origin::Disk(path), mime, owner)?;
    resolved.insert("url".into(), Value::String(url));
    Ok(answer)
}

fn add(origin: Origin, mime: String, owner: i64) -> Result<String, Fault> {
    let token = token(&origin, owner)?;
    let url = format!("{URL_PREFIX}{token}");
    let entry = Entry {
        origin,
        mime,
        owner,
        held: 0,
    };
    STREAMS.relock().entry(token).or_insert(entry).held += 1;
    Ok(url)
}

/// A URL for a paired host's file, owned as a local one is.
pub fn register_peer(file: PeerFile, mime: String, owner: i64) -> Result<String, Fault> {
    add(Origin::Peer(Arc::new(file)), mime, owner)
}

fn token_of(url: &str) -> Option<&str> {
    url.strip_prefix(URL_PREFIX)?.split(['?', '#']).next()
}

/// The paired host's file behind `url` while its page holds it.
pub fn peer_file(url: &str) -> Option<Arc<PeerFile>> {
    match &STREAMS.relock().get(token_of(url)?)?.origin {
        Origin::Peer(file) => Some(Arc::clone(file)),
        Origin::Disk(_) => None,
    }
}

/// Let go of one URL, forgotten once nothing holds it; only its owner may.
pub fn release(url: Option<&Value>, owner: i64) {
    let Some(token) = url
        .and_then(Value::as_str)
        .and_then(|url| url.strip_prefix(URL_PREFIX))
    else {
        return;
    };
    let mut streams = STREAMS.relock();
    if let Some(entry) = streams.get_mut(token).filter(|entry| entry.owner == owner) {
        entry.held -= 1;
        if entry.held == 0 {
            streams.remove(token);
        }
    }
}

/// Forget every URL a page held (its window closed).
pub fn release_owner(owner: i64) {
    STREAMS.relock().retain(|_, entry| entry.owner != owner);
}

#[derive(Debug, PartialEq, Eq)]
enum Range {
    Whole,
    Bytes(u64, u64),
    Invalid,
}

/// `bytes=a-b`, `bytes=a-`, `bytes=-n` against `size`; a single range only, anything else unsatisfiable.
fn parse_range(header: Option<&str>, size: u64) -> Range {
    let Some(header) = header.filter(|header| !header.is_empty()) else {
        return Range::Whole;
    };
    let digits = |part: &str| part.bytes().all(|b| b.is_ascii_digit());
    let Some((a, b)) = header
        .trim()
        .strip_prefix("bytes=")
        .and_then(|spec| spec.split_once('-'))
        .filter(|(a, b)| digits(a) && digits(b) && !(a.is_empty() && b.is_empty()))
    else {
        return Range::Invalid;
    };
    // A number too long for u64 is past any file, as JavaScript's rounding made it.
    let number = |part: &str| part.parse::<u64>().unwrap_or(u64::MAX);
    let (start, end) = if a.is_empty() {
        let suffix = number(b);
        if suffix == 0 {
            return Range::Invalid;
        }
        (size.saturating_sub(suffix), size.wrapping_sub(1))
    } else {
        let last = size.wrapping_sub(1);
        (
            number(a),
            if b.is_empty() {
                last
            } else {
                number(b).min(last)
            },
        )
    };
    if size == 0 || start >= size || end < start {
        return Range::Invalid;
    }
    Range::Bytes(start, end)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenParams {
    pub url: String,
    #[serde(default = "get")]
    pub method: String,
    #[serde(default)]
    pub range: Option<String>,
}

fn get() -> String {
    "GET".into()
}

/// The bytes of a file an answer is to stream, both ends inclusive.
#[derive(Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FileRange {
    pub path: String,
    pub start: u64,
    pub end: u64,
}

/// The same for a paired host's file: the bytes come from `fs.media.read`.
#[derive(Clone, Copy, Serialize, Debug, PartialEq, Eq)]
pub struct PeerRange {
    pub start: u64,
    pub end: u64,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Opened {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<FileRange>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peer: Option<PeerRange>,
}

fn status(status: u16) -> Opened {
    Opened {
        status,
        headers: Vec::new(),
        file: None,
        peer: None,
    }
}

/// `fs.media.open`: a player's request for `url`: its status, headers and the file range to stream (none for HEAD, an
/// empty file or a refusal). Unregistered tokens, other methods and anything but a regular file are 404.
pub fn open(params: &OpenParams) -> Opened {
    let entry = STREAMS
        .relock()
        .get(token_of(&params.url).unwrap_or(""))
        .map(|entry| (entry.origin.clone(), entry.mime.clone()));
    let Some((origin, mime)) = entry.filter(|_| matches!(params.method.as_str(), "GET" | "HEAD"))
    else {
        return status(404);
    };
    let size = match &origin {
        Origin::Peer(file) => file.size,
        Origin::Disk(path) => match std::fs::metadata(path) {
            Ok(meta) if meta.is_file() => meta.len(),
            _ => return status(404),
        },
    };
    let mut headers = vec![
        ("Accept-Ranges".to_string(), "bytes".to_string()),
        ("Content-Type".to_string(), mime),
        ("Cache-Control".to_string(), "no-store".to_string()),
    ];
    let range = parse_range(params.range.as_deref(), size);
    let (start, end, status) = match range {
        Range::Invalid => {
            headers.push(("Content-Range".into(), format!("bytes */{size}")));
            return Opened {
                status: 416,
                headers,
                ..self::status(416)
            };
        }
        Range::Whole => (0, size.checked_sub(1), 200),
        Range::Bytes(start, end) => {
            headers.push((
                "Content-Range".into(),
                format!("bytes {start}-{end}/{size}"),
            ));
            (start, Some(end), 206)
        }
    };
    let length = end.map_or(0, |end| end - start + 1);
    headers.push(("Content-Length".into(), length.to_string()));
    let (file, peer) = match (end.filter(|_| params.method == "GET"), origin) {
        (Some(end), Origin::Disk(path)) => (Some(FileRange { path, start, end }), None),
        (Some(end), Origin::Peer(_)) => (None, Some(PeerRange { start, end })),
        (None, _) => (None, None),
    };
    Opened {
        status,
        headers,
        file,
        peer,
    }
}

pub fn open_reply(params: &OpenParams) -> Result<Reply, Fault> {
    Reply::json(&open(params))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ranges_parse_like_a_media_element_asks() {
        for (header, expected) in [
            (None, Range::Whole),
            (Some("bytes=0-"), Range::Bytes(0, 99)),
            (Some("bytes=10-19"), Range::Bytes(10, 19)),
            (Some("bytes=90-500"), Range::Bytes(90, 99)),
            (Some("bytes=-10"), Range::Bytes(90, 99)),
            (Some("bytes=-500"), Range::Bytes(0, 99)),
            (Some("bytes=100-"), Range::Invalid),
            (Some("bytes=20-10"), Range::Invalid),
            (Some("bytes=-0"), Range::Invalid),
            (Some("bytes=-"), Range::Invalid),
            (Some("items=0-1"), Range::Invalid),
            (Some("bytes=0-1,5-6"), Range::Invalid),
            (Some("bytes=99999999999999999999999-"), Range::Invalid),
        ] {
            assert_eq!(parse_range(header, 100), expected, "{header:?}");
        }
        assert_eq!(parse_range(Some("bytes=0-"), 0), Range::Invalid);
    }

    fn opened(url: &str, method: &str, range: Option<&str>) -> Opened {
        open(&OpenParams {
            url: url.into(),
            method: method.into(),
            range: range.map(String::from),
        })
    }

    fn header<'a>(opened: &'a Opened, name: &str) -> Option<&'a str> {
        opened
            .headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    fn resolved(path: &std::path::Path, owner: i64) -> String {
        let answer = register(
            json!({"ok": true, "abs": path.to_string_lossy(), "mime": "video/webm", "size": 1008}),
            owner,
        )
        .unwrap();
        assert!(
            answer.get("abs").is_none(),
            "the path never reaches the page"
        );
        assert_eq!(answer["mime"], "video/webm");
        assert_eq!(answer["size"], 1008);
        answer["url"].as_str().unwrap().to_string()
    }

    #[test]
    fn answers_a_players_range_requests_for_registered_tokens_only() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("clip.webm");
        std::fs::write(&file, vec![7u8; 1008]).unwrap();
        let url = resolved(&file, 1);
        let token = url.strip_prefix(URL_PREFIX).unwrap();
        assert_eq!(token.len(), 32);
        assert!(
            token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        );
        let path = file.to_string_lossy().to_string();

        let first = opened(&url, "GET", Some("bytes=0-"));
        assert_eq!(first.status, 206);
        assert_eq!(header(&first, "content-range"), Some("bytes 0-1007/1008"));
        assert_eq!(header(&first, "accept-ranges"), Some("bytes"));
        assert_eq!(header(&first, "content-type"), Some("video/webm"));
        assert_eq!(header(&first, "cache-control"), Some("no-store"));
        assert_eq!(
            first.file,
            Some(FileRange {
                path: path.clone(),
                start: 0,
                end: 1007
            })
        );
        let middle = opened(&format!("{url}?x#t=4"), "GET", Some("bytes=100-109"));
        assert_eq!(header(&middle, "content-length"), Some("10"));
        assert_eq!(
            middle.file,
            Some(FileRange {
                path,
                start: 100,
                end: 109
            })
        );
        let whole = opened(&url, "GET", None);
        assert_eq!(whole.status, 200);
        assert_eq!(header(&whole, "content-length"), Some("1008"));
        assert!(header(&whole, "content-range").is_none());
        let past = opened(&url, "GET", Some("bytes=1008-"));
        assert_eq!(past.status, 416);
        assert_eq!(header(&past, "content-range"), Some("bytes */1008"));
        assert!(past.file.is_none());
        let head = opened(&url, "HEAD", Some("bytes=0-9"));
        assert_eq!(head.status, 206);
        assert!(head.file.is_none());

        assert_eq!(opened(&url, "POST", None).status, 404);
        assert_eq!(
            opened(&format!("{URL_PREFIX}guess"), "GET", None).status,
            404
        );
        assert_eq!(
            opened(
                &format!("{URL_PREFIX}{}", file.to_string_lossy()),
                "GET",
                None
            )
            .status,
            404
        );

        let empty = dir.path().join("empty.webm");
        std::fs::write(&empty, b"").unwrap();
        let empty = opened(&resolved(&empty, 1), "GET", None);
        assert_eq!(empty.status, 200);
        assert_eq!(header(&empty, "content-length"), Some("0"));
        assert!(empty.file.is_none());
        let folder = opened(&resolved(dir.path(), 1), "GET", None);
        assert_eq!(folder.status, 404);
        release_owner(1);
    }

    #[test]
    fn only_the_owner_releases_a_url_and_a_gone_page_releases_all_of_its() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.webm");
        std::fs::write(&file, b"abc").unwrap();
        let url = resolved(&file, 11);
        let other = resolved(&file, 12);
        release(Some(&json!(url)), 12);
        assert_eq!(opened(&url, "GET", None).status, 200);
        release(Some(&json!(url)), 11);
        assert_eq!(opened(&url, "GET", None).status, 404);
        release(Some(&json!(42)), 12);
        release(None, 12);
        assert_eq!(opened(&other, "GET", None).status, 200);
        release_owner(12);
        assert_eq!(opened(&other, "GET", None).status, 404);
    }

    #[test]
    fn a_file_keeps_its_address_until_it_changes_and_until_every_holder_let_go() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("shot.png");
        std::fs::write(&file, b"abc").unwrap();
        let url = resolved(&file, 31);
        assert_eq!(resolved(&file, 31), url);
        assert_ne!(resolved(&file, 32), url, "another page's is its own");
        release(Some(&json!(url)), 31);
        assert_eq!(opened(&url, "GET", None).status, 200, "still held once");
        release(Some(&json!(url)), 31);
        assert_eq!(opened(&url, "GET", None).status, 404);
        assert_eq!(resolved(&file, 31), url, "opened again");
        std::fs::write(&file, b"abcd").unwrap();
        assert_ne!(resolved(&file, 31), url);

        let there = |modified| {
            let file = PeerFile {
                device: "host".into(),
                tab: "tab".into(),
                window: 31,
                path: "/shot.png".into(),
                size: 9,
                modified,
            };
            register_peer(file, "image/png".into(), 31).unwrap()
        };
        assert_eq!(there(Some(1)), there(Some(1)));
        assert_ne!(there(Some(1)), there(Some(2)));
        assert_ne!(there(None), there(None), "an older host does not say");
        release_owner(31);
        release_owner(32);
    }

    #[test]
    fn a_paired_hosts_file_answers_ranges_and_names_no_file_here() {
        let url = register_peer(
            PeerFile {
                device: "host".into(),
                tab: "tab".into(),
                window: 21,
                path: "/clips/a.mp4".into(),
                size: 1000,
                modified: None,
            },
            "video/mp4".into(),
            21,
        )
        .unwrap();
        let part = opened(&url, "GET", Some("bytes=10-19"));
        assert_eq!(part.status, 206);
        assert_eq!(header(&part, "content-range"), Some("bytes 10-19/1000"));
        assert_eq!(part.peer, Some(PeerRange { start: 10, end: 19 }));
        assert!(part.file.is_none());
        assert_eq!(opened(&url, "GET", Some("bytes=1000-")).status, 416);
        assert_eq!(peer_file(&url).unwrap().path, "/clips/a.mp4");
        release(Some(&json!(url)), 21);
        assert!(peer_file(&url).is_none());
        assert_eq!(opened(&url, "GET", None).status, 404);
    }

    #[test]
    fn a_refusal_passes_unchanged_and_a_resolution_without_a_file_is_a_fault() {
        let refused = json!({"ok": false, "error": "missing", "code": "file_not_found"});
        assert_eq!(register(refused.clone(), 1).unwrap(), refused);
        assert_eq!(
            register(json!({"ok": true, "mime": "video/webm"}), 1)
                .unwrap_err()
                .code,
            "internal"
        );
    }
}
