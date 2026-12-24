//! What a video looks like without playing it: the poster of its card and the sheet of moments a model reads
//! (`frames.rs`), each made once and kept in the media cache (`media_cache.rs`). The frames come from the computer's
//! `ffmpeg`, else from the system's own decoder (the shell's `fs.videoFrames`, macOS), else one from the computer's
//! thumbnailer; a file none of them draws still has its length, size and path.
//!
//! One sheet is made at a time, and only from a file on this computer whose path was already checked.

use std::path::Path;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::fs::frames::{self, FRAME_SIDE};
use crate::fs::media_cache::{MediaCache, Source};
use crate::fs::picture::{MODEL, Picture};
use crate::fs::workspace::media_file;
use crate::fs::{disk, mime, video};

/// The shell gives up on the system's decoder sooner (10 s, after at most 1 s for its turn).
const SYSTEM: Duration = Duration::from_secs(12);
const SHEET: &str = "sheet";
const TIMES: &str = "sheet-times";

static MAKING: Mutex<()> = Mutex::const_new(());

/// A video on this computer as a model hears of it.
pub(crate) struct Seen {
    pub size: u64,
    pub facts: video::Facts,
    /// The moments drawn and the seconds they show; none when nothing here draws the video.
    pub sheet: Option<(Picture, Vec<f64>)>,
}

/// The file at `path` when it is a video; `draw` also makes its sheet of moments.
pub(crate) async fn seen(path: String, user_data: Option<&Path>, draw: bool) -> Option<Seen> {
    let file = path.clone();
    let (size, mtime_ms, mime, facts) = crate::server::on_pool(
        move || {
            let meta = disk::stat(&file).ok().filter(std::fs::Metadata::is_file)?;
            let mut head = [0; 512];
            let read = disk::read_into(&mut disk::open(&file).ok()?, &mut head).ok()?;
            let mime = mime::viewer(&head[..read], &file);
            mime.starts_with("video/")
                .then(|| (meta.len(), disk::mtime_ms(&meta), mime, video::facts(&file)))
        },
        "Reading a video panicked",
    )
    .await
    .ok()??;
    let source = Source {
        path: &path,
        size,
        mtime_ms,
    };
    let sheet = if draw {
        sheet(source, mime, facts, user_data.map(MediaCache::new)).await
    } else {
        None
    };
    Some(Seen { size, facts, sheet })
}

/// Draws a video that just arrived (`uploads::on_whole`), so the message that names it finds its sheet made.
pub(crate) fn arrived(user_data: &Path, path: &str) {
    if mime::viewer(&[], path).starts_with("video/")
        && let Ok(runtime) = tokio::runtime::Handle::try_current()
    {
        // Kept under the real path, which a message's video is read by.
        let path = media_file(None, path).unwrap_or_else(|_| path.to_owned());
        let user_data = user_data.to_owned();
        runtime.spawn(async move { seen(path, Some(&user_data), true).await });
    }
}

async fn sheet(
    source: Source<'_>,
    mime: &str,
    facts: video::Facts,
    cache: Option<MediaCache>,
) -> Option<(Picture, Vec<f64>)> {
    let kept = || {
        let cache = cache.as_ref()?;
        let times = serde_json::from_slice(&cache.get(source, TIMES)?).ok()?;
        Some((cache.picture(source, SHEET)?, times))
    };
    if let Some(kept) = kept() {
        return Some(kept);
    }
    let _one = MAKING.lock().await;
    // Another turn may have made it while this one waited.
    if let Some(kept) = kept() {
        return Some(kept);
    }
    let moments = frames::moments(facts.duration_ms);
    let mut drawn = frames::ffmpeg(source.path, mime, &moments).await;
    if drawn.is_empty() {
        drawn = system(source.path, &moments).await;
    }
    let (times, frames): (Vec<f64>, Vec<Vec<u8>>) = drawn.into_iter().unzip();
    let (picture, times) = crate::server::on_pool(
        move || frames::sheet(&frames, MODEL).map(|picture| (picture, times)),
        "Drawing a video's sheet panicked",
    )
    .await
    .ok()??;
    if let Some(cache) = &cache {
        cache.put_picture(source, SHEET, &picture);
        cache.put(source, TIMES, json!(times).to_string().as_bytes());
    }
    Some((picture, times))
}

/// The frames the system's own decoder draws; its thumbnail as the first one when it has only that.
async fn system(path: &str, moments: &[f64]) -> Vec<(f64, Vec<u8>)> {
    let asked = json!({"path": path, "at": moments, "side": FRAME_SIDE});
    let answer = tokio::time::timeout(
        SYSTEM,
        crate::ipc::shell_request::<Value>("fs.videoFrames", &asked),
    )
    .await;
    let decoded = |data: &Value| STANDARD.decode(data.as_str()?).ok();
    let frames: Vec<_> = answer
        .ok()
        .and_then(Result::ok)
        .and_then(|answer| {
            answer["frames"].as_array().map(|frames| {
                frames
                    .iter()
                    .filter_map(|frame| Some((frame["at"].as_f64()?, decoded(&frame["jpeg"])?)))
                    .collect()
            })
        })
        .unwrap_or_default();
    if !frames.is_empty() {
        return frames;
    }
    match super::os_thumbnail::png(path, FRAME_SIDE).await {
        Some(png) => vec![(0.0, png)],
        None => Vec::new(),
    }
}

/// The poster `ffmpeg` draws for a card whose video the computer's thumbnailer does not know (WebM on macOS).
pub(super) async fn poster(path: &str, answer: &Value) -> Option<Vec<u8>> {
    let mime = answer["mime"]
        .as_str()
        .filter(|m| m.starts_with("video/"))?;
    // A moment in: many recordings open on black.
    let at = answer["durationMs"]
        .as_f64()
        .map_or(0.0, |ms| (ms / 10_000.0).min(3.0));
    let (_, jpeg) = frames::ffmpeg(path, mime, &[at]).await.pop()?;
    Some(jpeg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_video_tells_its_facts_and_its_sheet_is_made_once() {
        let clip = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../../e2e/media/clip.mp4"
        );
        let profile = tempfile::tempdir().unwrap();
        let path = profile.path().join("clip.mp4");
        std::fs::copy(clip, &path).unwrap();
        let path = path.to_string_lossy().into_owned();
        let found = seen(path.clone(), Some(profile.path()), false)
            .await
            .unwrap();
        assert!(found.facts.duration_ms.is_some_and(|ms| ms > 0));
        assert!(found.facts.size().is_some());
        assert!(found.sheet.is_none());

        // What was kept is used, also on a computer that could not draw it again.
        let mtime_ms = disk::mtime_ms(&disk::stat(&path).unwrap());
        let source = Source {
            path: &path,
            size: found.size,
            mtime_ms,
        };
        let cache = MediaCache::new(profile.path());
        let kept = Picture {
            mime: "image/jpeg",
            bytes: vec![1, 2, 3],
            width: 10,
            height: 5,
        };
        cache.put_picture(source, SHEET, &kept);
        cache.put(source, TIMES, b"[0.5,1.5]");
        let again = seen(path, Some(profile.path()), true).await.unwrap();
        assert_eq!(again.sheet, Some((kept, vec![0.5, 1.5])));

        let text = profile.path().join("notes.txt");
        std::fs::write(&text, "no video").unwrap();
        let text = text.to_string_lossy().into_owned();
        assert!(seen(text, None, true).await.is_none());
    }
}
