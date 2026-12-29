//! The pictures and videos of a turn, made ready for whichever model answers it, once on the computer the tab runs on
//! and before its lane has the message, so every backend gets the same.
//!
//! - A picture larger than a model takes in goes as a smaller copy ([`MODEL`]). The picture itself stays a file here.
//! - A video the message names (`@path`) goes as one picture of moments spread over it (`ipc/fs/video.rs`).
//! - Only what a read of the tab may open is read (`workspace::media_file`): nothing the message names relative to the
//!   tab's folder, or by a link in it, is read outside it, and an original is a file of the upload store or that folder.
//! - A note after the message, which the page takes off again (`prompt-text.ts`), tells the agent each file's path,
//!   size and length, and which picture shows what, so it can open the original.
//!
//! The note's lines are read back by the page to hide the pictures added here and to open an original from its small
//! copy (`src/renderer/lib/prompt-media.ts`): change both together.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex as StdMutex, Weak};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use momo_base::relock::Relock;
use serde_json::{Value, json};
use tokio::sync::{Mutex, OwnedMutexGuard};

use crate::agent::BackendId;
use crate::agent::attachments::InlineMedia;
use crate::fs::picture::{self, MODEL, Picture};
use crate::fs::workspace;
use crate::ipc::fs::video::{self, Seen};
use crate::web::uploads;

/// Pictures one turn may carry (`attachments.rs` `MAX_IMAGES`), and videos shown in one: the rest are named only.
const PICTURES: usize = 20;
const SHEETS: usize = 3;
/// The largest picture file read for a group's question, and the formats every model takes.
const PICTURE_FILE: u64 = 64 * 1024 * 1024;
const MODEL_TYPES: [&str; 4] = ["image/png", "image/jpeg", "image/webp", "image/gif"];
/// How long a turn waits for the one sent before it in its tab.
const ORDER: Duration = Duration::from_secs(30);
/// How long a turn waits for the sheets of its videos; one still being drawn then goes by its path. The page gives a
/// message's receipt 30 s.
const DRAWING: Duration = Duration::from_secs(12);
const HEADING: &str = "Attached media (added by Momo, not typed):";
const VIDEOS: [&str; 8] = ["mp4", "m4v", "mov", "webm", "mkv", "avi", "mpg", "mpeg"];

type Lane = Arc<Mutex<()>>;
static LANES: LazyLock<StdMutex<HashMap<String, Weak<Mutex<()>>>>> =
    LazyLock::new(StdMutex::default);

/// The tab's turn to send: drawing a video takes seconds, and a message sent after it must not overtake it. A turn
/// that waited too long goes on without.
pub(super) async fn order(tab: &str) -> Option<OwnedMutexGuard<()>> {
    let lane: Lane = {
        let mut lanes = LANES.relock();
        lanes.retain(|_, lane| lane.strong_count() > 0);
        let held = lanes.get(tab).and_then(Weak::upgrade);
        held.unwrap_or_else(|| {
            let lane = Lane::default();
            lanes.insert(tab.to_owned(), Arc::downgrade(&lane));
            lane
        })
    };
    tokio::time::timeout(ORDER, lane.lock_owned()).await.ok()
}

/// The videos `text` names, as it writes them.
fn videos(text: &str) -> Vec<String> {
    super::turn_uploads::mentions(text)
        .into_iter()
        .filter(|path| {
            path.rsplit_once('.')
                .is_some_and(|(_, ext)| VIDEOS.iter().any(|v| ext.eq_ignore_ascii_case(v)))
        })
        .map(str::to_owned)
        .collect()
}

/// Whether `command` carries a picture or names a video.
pub(super) fn wanted(command: &Value) -> bool {
    command["images"].as_array().is_some_and(|i| !i.is_empty())
        || !videos(command["message"].as_str().unwrap_or_default()).is_empty()
}

fn amount(bytes: u64) -> String {
    if bytes < 1024 * 1024 {
        format!("{:.0} KB", (bytes as f64 / 1024.0).max(1.0))
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

fn clock(seconds: f64) -> String {
    let whole = seconds.max(0.0) as u64;
    let (hours, minutes, rest) = (whole / 3600, whole / 60 % 60, whole % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{rest:02}")
    } else {
        format!("{minutes}:{rest:02}")
    }
}

/// A picture block: its smaller copy when it needs one, and what its own bytes were then.
struct Shrunk {
    copy: Picture,
    bytes: Vec<u8>,
    from: (u32, u32),
}

fn shrink(data: &str) -> Option<Shrunk> {
    let bytes = STANDARD.decode(data).ok()?;
    let copy = picture::shrink(&bytes, MODEL)?;
    let from = picture::dimensions(&bytes)?;
    Some(Shrunk { copy, bytes, from })
}

fn extension(mime: &str) -> &'static str {
    match mime {
        "image/jpeg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        _ => "png",
    }
}

/// The original a page kept for a picture it made smaller itself: a file here, named beside the block. It is in the
/// upload store or the tab's folder; any other path is the page's word only.
fn kept_original(block: &mut Value, folders: &[PathBuf]) -> Option<(String, u64, (u32, u32))> {
    let path = block.as_object_mut()?.remove("path")?;
    let path = path
        .as_str()
        .filter(|path| Path::new(path).is_absolute() && !path.contains(['"', '\n', '\r']))?;
    let mut head = Vec::new();
    let real = folders
        .iter()
        .find_map(|folder| workspace::file_under(folder, path).ok())?;
    let file = std::fs::File::open(real).ok()?;
    let size = file
        .metadata()
        .ok()
        .filter(std::fs::Metadata::is_file)?
        .len();
    std::io::Read::read_to_end(&mut std::io::Read::take(file, 1024 * 1024), &mut head).ok()?;
    let from = picture::dimensions(&head)?;
    Some((path.to_owned(), size, from))
}

/// What [`prepare`] made of a turn's media, put into it by [`Media::add`] once the typed turn was observed as it is.
pub(super) struct Media {
    images: Vec<Value>,
    note: String,
}

impl Media {
    pub(super) fn add(self, command: &mut Value) {
        if !self.images.is_empty() {
            command["images"] = Value::Array(self.images);
        }
        if !self.note.is_empty() {
            let text = command["message"].as_str().unwrap_or_default();
            command["message"] = crate::sidecar::with_note(text, &self.note).into();
        }
    }
}

/// Makes the pictures and videos of `command` ready. Nothing here fails a turn: what cannot be made smaller or drawn
/// goes as it is, or by its path.
pub(super) async fn prepare(
    command: &Value,
    cwd: &str,
    user_data: Option<&Path>,
    backend: BackendId,
) -> Media {
    let blocks = command["images"].as_array().cloned().unwrap_or_default();
    let (mut images, mut note) = pictures(blocks, cwd, user_data).await;
    let text = command["message"].as_str().unwrap_or_default();
    // A slash command keeps its words to itself.
    if text.trim_start().starts_with('/') {
        note.clear();
        return Media { images, note };
    }
    let ready_by = tokio::time::Instant::now() + DRAWING;
    for (index, (path, real)) in readable(videos(text), cwd).await.into_iter().enumerate() {
        let drawn = video::seen(real.clone(), user_data, index < SHEETS);
        let seen = match tokio::time::timeout_at(ready_by, drawn).await {
            Ok(seen) => seen,
            Err(_) => video::seen(real, user_data, false).await,
        };
        let Some(seen) = seen else {
            continue;
        };
        let shown = attach(&mut images, seen.sheet.as_ref(), user_data, backend).await;
        describe(&mut note, &path, &seen, shown.as_deref());
    }
    if !note.is_empty() {
        note = format!("{HEADING}\n{}", note.trim_end());
    }
    Media { images, note }
}

/// The files of a bot group's question (`roomMedia`), made ready as [`prepare`] makes a turn's: `{images: [{name,
/// mimeType, data}], note}`. Each picture and each video's moments go inline while the turn has room for them; the
/// question itself names every file. Only a file of the rooms or of the upload store is read.
pub(super) async fn of_files(paths: Vec<String>, profile: &Path, backend: BackendId) -> Value {
    let folders = [
        profile.join(crate::agentctl::journal::rooms::FILES_FOLDER),
        uploads::folder(profile),
    ];
    let checked = move || {
        let real = |path: &String| {
            let mut found = folders
                .iter()
                .filter_map(|folder| workspace::file_under(folder, path).ok());
            found.next()
        };
        let named = paths.into_iter().filter(|p| !p.contains(['"', '\n', '\r']));
        named
            .filter_map(|path| Some((real(&path)?, path)))
            .map(|(real, path)| (crate::fs::mime::of_file(&real), real, path))
            .collect::<Vec<_>>()
    };
    let files = crate::server::on_pool(checked, "Checking a group's files panicked")
        .await
        .unwrap_or_default();
    let (mut images, mut names, mut note) = (Vec::new(), Vec::new(), String::new());
    let mut used = InlineMedia::default();
    let ready_by = tokio::time::Instant::now() + DRAWING;
    let mut sheets = 0;
    for (mime, real, path) in files {
        let name = path.rsplit(['/', '\\']).next().unwrap_or_default();
        if mime.starts_with("image/") {
            let Some(picture) = picture_of(real, mime).await else {
                continue;
            };
            if !used.admit(picture.bytes.len() as u64, InlineMedia::TURN_LIMIT) {
                continue;
            }
            images.push(json!({"data":STANDARD.encode(&picture.bytes),"mimeType":picture.mime}));
            names.push(name.to_owned());
            let _ = writeln!(
                note,
                "- Picture {} {} \"{path}\".",
                images.len(),
                if picture.smaller {
                    "is a smaller copy of"
                } else {
                    "is"
                },
            );
        } else if mime.starts_with("video/") {
            sheets += 1;
            let drawn = video::seen(real.clone(), Some(profile), sheets <= SHEETS);
            let seen = match tokio::time::timeout_at(ready_by, drawn).await {
                Ok(seen) => seen,
                Err(_) => video::seen(real, Some(profile), false).await,
            };
            let Some(mut seen) = seen else {
                continue;
            };
            let weight = |sheet: &(Picture, Vec<f64>)| sheet.0.bytes.len() as u64;
            seen.sheet = seen.sheet.filter(|sheet| {
                !reads_pictures(backend) || used.admit(weight(sheet), InlineMedia::TURN_LIMIT)
            });
            let shown = attach(&mut images, seen.sheet.as_ref(), Some(profile), backend).await;
            if images.len() > names.len() {
                names.push(name.to_owned());
            }
            describe(&mut note, &path, &seen, shown.as_deref());
        }
    }
    let images: Vec<Value> = images
        .into_iter()
        .zip(names)
        .map(|(image, name)| json!({"name":name,"mimeType":image["mimeType"],"data":image["data"]}))
        .collect();
    if !note.is_empty() {
        note = format!("\n\n{HEADING}\n{}", note.trim_end());
    }
    json!({"images":images,"note":note})
}

struct FilePicture {
    mime: String,
    bytes: Vec<u8>,
    smaller: bool,
}

/// The picture file `path` as a model takes it; none when it is too large to read or in a format nothing here turns
/// into one a model reads.
async fn picture_of(path: String, mime: &'static str) -> Option<FilePicture> {
    let read = move || {
        let size = std::fs::metadata(&path).ok()?.len();
        (size <= PICTURE_FILE).then(|| std::fs::read(&path).ok())?
    };
    let mut bytes = tokio::task::spawn_blocking(read).await.ok()??;
    let mut mime = mime.to_owned();
    if !MODEL_TYPES.contains(&mime.as_str()) {
        let made = crate::ipc::fs::to_model(&STANDARD.encode(&bytes), &mime)
            .await
            .ok()?;
        bytes = STANDARD.decode(made["data"].as_str()?).ok()?;
        mime = made["mimeType"]
            .as_str()
            .filter(|mime| MODEL_TYPES.contains(mime))?
            .to_owned();
    }
    let shrunk = move || match picture::shrink(&bytes, MODEL) {
        Some(copy) => FilePicture {
            mime: copy.mime.to_owned(),
            bytes: copy.bytes,
            smaller: true,
        },
        None => FilePicture {
            mime,
            bytes,
            smaller: false,
        },
    };
    tokio::task::spawn_blocking(shrunk).await.ok()
}

/// The files among `named` a turn may read: each one's path on this computer, and the real one it is read by.
async fn readable(named: Vec<String>, cwd: &str) -> Vec<(String, String)> {
    if named.is_empty() {
        return Vec::new();
    }
    let cwd = cwd.to_owned();
    let checked = move || {
        let mut found: Vec<(String, String)> = Vec::new();
        for raw in named {
            let root = Some(cwd.as_str());
            let Ok(real) = workspace::media_file(root, &raw) else {
                continue;
            };
            let Ok(path) = workspace::read_path(root, &raw.into()) else {
                continue;
            };
            if !path.contains(['"', '\n', '\r']) && !found.iter().any(|(have, _)| *have == path) {
                found.push((path, real));
            }
        }
        found
    };
    crate::server::on_pool(checked, "Checking a turn's videos panicked")
        .await
        .unwrap_or_default()
}

async fn pictures(
    mut blocks: Vec<Value>,
    cwd: &str,
    user_data: Option<&Path>,
) -> (Vec<Value>, String) {
    let mut note = String::new();
    if blocks.is_empty() {
        return (blocks, note);
    }
    let folders: Vec<PathBuf> = user_data
        .map(uploads::folder)
        .into_iter()
        .chain((!cwd.is_empty()).then(|| PathBuf::from(cwd)))
        .collect();
    let made = tokio::task::spawn_blocking(move || {
        let made: Vec<_> = blocks
            .iter_mut()
            .map(|block| {
                let kept = kept_original(block, &folders);
                let shrunk = block["data"].as_str().and_then(shrink);
                (kept, shrunk)
            })
            .collect();
        (blocks, made)
    })
    .await;
    // Only a runtime that is shutting down drops this work, and the turn with it.
    let Ok((mut blocks, made)) = made else {
        return (Vec::new(), note);
    };
    for (index, (block, (mut original, shrunk))) in blocks.iter_mut().zip(made).enumerate() {
        if let Some(Shrunk { copy, bytes, from }) = shrunk {
            if let (None, Some(dir)) = (&original, user_data) {
                let mime = block["mimeType"].as_str().unwrap_or_default();
                let name = format!("picture-{}.{}", index + 1, extension(mime));
                original = keep(dir, &name, bytes)
                    .await
                    .map(|(path, size)| (path, size, from));
            }
            block["data"] = STANDARD.encode(copy.bytes).into();
            block["mimeType"] = copy.mime.into();
        }
        if let Some((path, size, (width, height))) = original {
            let _ = writeln!(
                note,
                "- Picture {} is a smaller copy. Original: \"{path}\" ({width}×{height}, {}).",
                index + 1,
                amount(size),
            );
        }
    }
    (blocks, note)
}

async fn keep(user_data: &Path, name: &str, bytes: Vec<u8>) -> Option<(String, u64)> {
    let kept = uploads::open(user_data)
        .store(
            momo_base::clock::now_ms() as i64,
            uploads::Limits::default(),
            uploads::LOCAL_DEVICE,
            name,
            bytes,
        )
        .await
        .ok()?;
    Some((kept.path, kept.size))
}

fn reads_pictures(backend: BackendId) -> bool {
    use crate::agent::DirectApiProvider::{OpenAiCompatible, OpenRouter};
    !matches!(backend, BackendId::DirectApi(OpenRouter | OpenAiCompatible))
}

/// Puts a video's sheet with the turn; how the note says where it is. A provider whose models often read text only
/// gets the sheet as a file, since a picture they cannot take would fail the turn.
async fn attach(
    images: &mut Vec<Value>,
    sheet: Option<&(Picture, Vec<f64>)>,
    user_data: Option<&Path>,
    backend: BackendId,
) -> Option<String> {
    let (picture, times) = sheet?;
    let times: Vec<String> = times.iter().map(|at| clock(*at)).collect();
    let moments = format!(
        "{} moments of it, left to right and top to bottom: {}",
        times.len(),
        times.join(", ")
    );
    if reads_pictures(backend) && images.len() < PICTURES {
        let mut block = json!({
            "type": "image", "data": STANDARD.encode(&picture.bytes), "mimeType": picture.mime,
        });
        // One delivery id for the whole message.
        if let Some(id) = images.first().and_then(|i| i["clientMessageId"].as_str()) {
            block["clientMessageId"] = id.into();
        }
        images.push(block);
        return Some(format!("Picture {} shows {moments}", images.len()));
    }
    let name = format!("video-moments.{}", extension(picture.mime));
    let (path, _) = keep(user_data?, &name, picture.bytes.clone()).await?;
    Some(format!("The picture \"{path}\" shows {moments}"))
}

fn describe(note: &mut String, path: &str, seen: &Seen, shown: Option<&str>) {
    let mut facts = Vec::new();
    if let Some(ms) = seen.facts.duration_ms {
        facts.push(format!("{} long", clock(ms as f64 / 1000.0)));
    }
    if let Some((width, height)) = seen.facts.size() {
        facts.push(format!("{width}×{height}"));
    }
    facts.push(amount(seen.size));
    let _ = write!(note, "- Video \"{path}\" ({}).", facts.join(", "));
    if let Some(shown) = shown {
        let _ = write!(note, " {shown}.");
    }
    note.push('\n');
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{DirectApiProvider, ProviderCliKind};
    use crate::fs::media_cache::{MediaCache, Source};
    use futures_util::FutureExt as _;

    const CLAUDE: BackendId = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);

    fn png(width: u32, height: u32) -> Vec<u8> {
        picture::noisy(width, height, 255)
    }

    async fn ready(command: &mut Value, profile: &Path, backend: BackendId) {
        ready_in(command, profile, profile, backend).await;
    }

    async fn ready_in(command: &mut Value, cwd: &Path, profile: &Path, backend: BackendId) {
        let media = prepare(command, cwd.to_str().unwrap(), Some(profile), backend).await;
        media.add(command);
    }

    fn note(command: &Value) -> &str {
        let text = command["message"].as_str().unwrap();
        text.split_once("<momo-bot-note>\n").map_or("", |(_, n)| n)
    }

    /// A clip with a sheet kept for it, as if this computer had drawn it.
    fn clip(profile: &Path) -> String {
        clip_in(profile, profile)
    }

    fn clip_in(folder: &Path, profile: &Path) -> String {
        let path = folder.join("clip one.mp4");
        let fixture = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../../e2e/media/clip.mp4"
        );
        std::fs::copy(fixture, &path).unwrap();
        // As the turn reads it: a temporary folder may sit behind a link.
        let path = workspace::media_file(None, path.to_str().unwrap()).unwrap();
        let meta = crate::fs::disk::stat(&path).unwrap();
        let source = Source {
            path: &path,
            size: meta.len(),
            mtime_ms: crate::fs::disk::mtime_ms(&meta),
        };
        let cache = MediaCache::new(profile);
        let sheet = Picture {
            mime: "image/jpeg",
            bytes: vec![9; 8],
            width: 4,
            height: 2,
        };
        cache.put_picture(source, "sheet", &sheet);
        cache.put(source, "sheet-times", b"[0.375,1.125]");
        path
    }

    #[tokio::test]
    async fn a_picture_too_large_for_a_model_goes_smaller_and_its_original_stays_a_file() {
        let profile = tempfile::tempdir().unwrap();
        let large = png(2600, 40);
        let small = png(30, 20);
        let mut command = json!({"type":"prompt","message":"compare","images":[
            {"type":"image","data":STANDARD.encode(&small),"mimeType":"image/png","clientMessageId":"m"},
            {"type":"image","data":STANDARD.encode(&large),"mimeType":"image/png","clientMessageId":"m"},
        ]});
        ready(&mut command, profile.path(), CLAUDE).await;
        assert_eq!(command["images"][0]["data"], STANDARD.encode(&small));
        let sent = STANDARD
            .decode(command["images"][1]["data"].as_str().unwrap())
            .unwrap();
        assert_eq!(picture::dimensions(&sent).unwrap().0, MODEL.side);
        assert_eq!(command["images"][1]["clientMessageId"], "m");
        let note = note(&command);
        assert!(note.contains("- Picture 2 is a smaller copy. Original: \""));
        assert!(!note.contains("Picture 1"));
        let path = note.split('"').nth(1).unwrap();
        assert_eq!(std::fs::read(path).unwrap(), large);
        assert!(note.contains("(2600×40, "));
    }

    #[tokio::test]
    async fn a_groups_files_go_as_pictures_and_only_from_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path();
        let folder = profile.join("room-files/room/one");
        std::fs::create_dir_all(&folder).unwrap();
        let file = |name: &str, bytes: &[u8]| {
            std::fs::write(folder.join(name), bytes).unwrap();
            folder.join(name).to_string_lossy().into_owned()
        };
        let small = png(30, 20);
        let paths = vec![
            file("small.png", &small),
            file("large.png", &png(2600, 40)),
            file("part.glb", b"glTF"),
            clip_in(&folder, profile),
        ];
        let made = of_files(paths.clone(), profile, CLAUDE).await;
        let images = made["images"].as_array().unwrap();
        let names: Vec<_> = images.iter().map(|image| &image["name"]).collect();
        assert_eq!(names, ["small.png", "large.png", "clip one.mp4"]);
        assert_eq!(images[0]["data"], STANDARD.encode(&small));
        assert_eq!(images[2]["mimeType"], "image/jpeg");
        let note = made["note"].as_str().unwrap();
        for said in [
            "- Picture 1 is \"",
            "- Picture 2 is a smaller copy of \"",
            "(0:01 long",
        ] {
            assert!(note.contains(said), "{said}: {note}");
        }
        assert!(!note.contains("part.glb"));
        // A model that may read no pictures gets a video's moments as a file.
        let reader = BackendId::DirectApi(DirectApiProvider::OpenRouter);
        let made = of_files(paths[3..].to_vec(), profile, reader).await;
        assert_eq!(made["images"], json!([]));
        assert!(made["note"].as_str().unwrap().contains("clip one.mp4"));
        // Nothing outside the rooms' files and the uploads is read, whoever names it.
        let outside = profile.join("private.png");
        std::fs::write(&outside, &small).unwrap();
        let mut others = vec![
            outside.to_string_lossy().into_owned(),
            folder
                .join("../../../private.png")
                .to_string_lossy()
                .into_owned(),
        ];
        if crate::fs::disk::test_symlink(&outside, &folder.join("link.png")) {
            others.push(folder.join("link.png").to_string_lossy().into_owned());
        }
        let made = of_files(others, profile, CLAUDE).await;
        assert_eq!(made, json!({"images":[],"note":""}));
    }

    #[tokio::test]
    async fn an_original_the_page_kept_is_named_and_leaves_the_block() {
        let profile = tempfile::tempdir().unwrap();
        let original = profile.path().join("shot.png");
        std::fs::write(&original, png(300, 200)).unwrap();
        let block = |path: &str| json!({"type":"image","data":STANDARD.encode(png(30, 20)),"mimeType":"image/png","path":path});
        let mut command = json!({"type":"prompt","message":"look","images":[
            block(original.to_str().unwrap()), block("relative.png"),
        ]});
        ready(&mut command, profile.path(), CLAUDE).await;
        assert!(command["images"][0].get("path").is_none());
        assert!(command["images"][1].get("path").is_none());
        let named = format!(
            "- Picture 1 is a smaller copy. Original: \"{}\" (300×200, ",
            original.display()
        );
        assert!(note(&command).contains(&named), "{command}");
        assert!(!note(&command).contains("Picture 2"));
    }

    #[tokio::test]
    async fn an_original_outside_the_tabs_folder_and_the_upload_store_is_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let (profile, cwd) = (dir.path().join("profile"), dir.path().join("work"));
        std::fs::create_dir(&cwd).unwrap();
        let outside = dir.path().join("private.png");
        std::fs::write(&outside, png(300, 200)).unwrap();
        let kept = uploads::open(&profile)
            .store(
                momo_base::clock::now_ms() as i64,
                uploads::Limits::default(),
                "phone",
                "sent.png",
                png(300, 200),
            )
            .await
            .unwrap_or_else(|_| panic!("not stored"))
            .path;
        let mut paths = vec![
            kept.clone(),
            outside.to_string_lossy().into_owned(),
            cwd.join("../private.png").to_string_lossy().into_owned(),
        ];
        let link = cwd.join("link.png");
        if crate::fs::disk::test_symlink(&outside, &link) {
            paths.push(link.to_string_lossy().into_owned());
        }
        let blocks: Vec<_> = paths
            .iter()
            .map(|path| json!({"type":"image","data":STANDARD.encode(png(30, 20)),"mimeType":"image/png","path":path}))
            .collect();
        let mut command = json!({"type":"prompt","message":"look","images":blocks});
        ready_in(&mut command, &cwd, &profile, CLAUDE).await;
        let note = note(&command);
        let expected = format!("- Picture 1 is a smaller copy. Original: \"{kept}\" (");
        assert!(note.contains(&expected));
        assert_eq!(note.matches("Original").count(), 1, "{note}");
        // The allowed upload itself may live under /private/var on macOS.
        let note = note.replacen(&expected, "", 1);
        assert!(!note.contains("private") && !note.contains("link"));
    }

    #[tokio::test]
    async fn a_video_that_leaves_the_tabs_folder_is_not_drawn() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("work");
        std::fs::create_dir(&cwd).unwrap();
        let outside = clip(dir.path());
        std::fs::copy(&outside, dir.path().join("away.mp4")).unwrap();
        let mut named = vec!["../away.mp4"];
        if crate::fs::disk::test_symlink(Path::new(&outside), &cwd.join("link.mp4")) {
            named.push("link.mp4");
        }
        let link = cwd.join("link.mp4").to_string_lossy().into_owned();
        named.push(&link);
        for path in named {
            let message = format!("what is in @\"{path}\"?");
            let mut command = json!({"type":"prompt","message":message});
            ready_in(&mut command, &cwd, dir.path(), CLAUDE).await;
            assert_eq!(command, json!({"type":"prompt","message":message}));
        }
        // One in the folder goes, by its relative path; an absolute path may name any file, as every read may.
        std::fs::copy(&outside, cwd.join("inside.mp4")).unwrap();
        for (path, shown) in [
            ("inside.mp4", "work/inside.mp4"),
            (&outside, "clip one.mp4"),
        ] {
            let mut command = json!({"type":"prompt","message":format!("see @\"{path}\"")});
            ready_in(&mut command, &cwd, dir.path(), CLAUDE).await;
            let note = note(&command).replace('\\', "/");
            assert!(note.contains(&format!("{shown}\" (0:01 long")), "{command}");
        }
    }

    #[tokio::test]
    async fn a_named_video_goes_as_a_sheet_of_moments_with_its_path() {
        let profile = tempfile::tempdir().unwrap();
        let path = clip(profile.path());
        let message = format!("what happens in @\"{path}\"?");
        for backend in [
            BackendId::Omp,
            CLAUDE,
            BackendId::ProviderCli(ProviderCliKind::Codex),
            BackendId::ProviderCli(ProviderCliKind::Antigravity),
            BackendId::DirectApi(DirectApiProvider::Anthropic),
        ] {
            let mut command = json!({"type":"prompt","message":message});
            assert!(wanted(&command));
            ready(&mut command, profile.path(), backend).await;
            assert_eq!(command["images"].as_array().unwrap().len(), 1);
            assert_eq!(command["images"][0]["data"], STANDARD.encode([9; 8]));
            let text = command["message"].as_str().unwrap();
            assert!(text.starts_with(&format!("{message}\n\n<momo-bot-note>\n")));
            assert!(text.contains(&format!("- Video \"{path}\" (0:01 long, 160×90, 15 KB).")));
            assert!(text.contains(
                "Picture 1 shows 2 moments of it, left to right and top to bottom: 0:00, 0:01."
            ));
        }
        // A provider whose models may read no pictures gets the sheet as a file.
        let mut command = json!({"type":"prompt","message":message});
        let text_only = BackendId::DirectApi(DirectApiProvider::OpenAiCompatible);
        ready(&mut command, profile.path(), text_only).await;
        assert!(command["images"].is_null());
        let sheet = note(&command).split("The picture \"").nth(1).unwrap();
        let sheet = sheet.split('"').next().unwrap();
        assert_eq!(std::fs::read(sheet).unwrap(), [9; 8]);
    }

    #[tokio::test]
    async fn words_without_media_and_commands_stay_as_typed() {
        let profile = tempfile::tempdir().unwrap();
        let path = clip(profile.path());
        for message in [
            "read @notes.txt and mail a@b.mp4".to_owned(),
            format!("/compact @\"{path}\""),
            "see @//server/share/clip.mp4 and @gone.mp4".to_owned(),
        ] {
            let mut command = json!({"type":"prompt","message":message});
            ready(&mut command, profile.path(), CLAUDE).await;
            assert_eq!(command, json!({"type":"prompt","message":message}));
        }
        assert!(!wanted(&json!({"message":"read @notes.txt"})));
    }

    #[tokio::test]
    async fn a_later_turn_of_the_tab_waits_for_the_one_before() {
        let first = order("tab-order").await.unwrap();
        let mut second = Box::pin(order("tab-order"));
        assert!(second.as_mut().now_or_never().is_none());
        assert!(order("another-tab").await.is_some());
        drop(first);
        assert!(second.await.is_some());
    }
}
