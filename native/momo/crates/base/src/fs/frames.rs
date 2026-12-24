//! A few moments of a video as one picture a model can read: every backend takes a picture, none takes a long
//! recording. The moments are spread over the whole length, more of them for a longer video, and laid out row by row in
//! one JPEG sheet, so a video costs a turn one picture whatever its size.
//!
//! The frames come from the computer's own `ffmpeg` when it has one ([`ffmpeg`]); the caller has the system's decoder
//! for a computer without (`ipc/fs/video.rs` in the core). `ffmpeg` is told the container's demuxer, so a playlist or a
//! script that only calls itself a video is refused, and may open local files only. One process draws one frame: a
//! handful of 4K decoders at once would cost gigabytes.

use std::collections::BTreeMap;
use std::io::Cursor;
use std::sync::LazyLock;
use std::time::Duration;

use futures_util::stream::{self, StreamExt};
use image::{ImageFormat, Rgb, RgbImage};

use super::picture::{self, Fit, Picture};
use crate::run::{Exec, Opts, Runner, Slots, find_on_path, host_platform, spawn_env_base};
use crate::server::Scope;

/// The most moments one sheet shows.
const MOMENTS: usize = 12;
/// Pixels between two frames.
const GAP: u32 = 6;
/// The longest side of one drawn frame; a sheet's cells are smaller.
pub const FRAME_SIDE: u32 = 960;
/// One frame's process, and all of a sheet's: past it the sheet shows what was drawn.
const ONE: Duration = Duration::from_secs(12);
const ALL: Duration = Duration::from_secs(20);
const RUNNING: usize = 3;
const FRAME_BYTES: usize = 4 * 1024 * 1024;

static SLOTS: LazyLock<Slots> = LazyLock::new(|| Slots::new(RUNNING));

/// The seconds a sheet of a video this long shows: the middle of equal parts. One frame when the length is unknown.
pub fn moments(duration_ms: Option<u64>) -> Vec<f64> {
    let Some(duration) = duration_ms
        .map(|ms| ms as f64 / 1000.0)
        .filter(|s| *s > 0.0)
    else {
        return vec![0.0];
    };
    let count = ((duration.sqrt() * 1.5).ceil() as usize).clamp(2, MOMENTS);
    (0..count)
        .map(|index| duration * (index as f64 + 0.5) / count as f64)
        .collect()
}

/// The demuxer of a container this build recognised by its header.
fn demuxer(mime: &str) -> Option<&'static str> {
    Some(match mime {
        "video/mp4" | "video/quicktime" | "video/x-m4v" => "mov",
        "video/webm" | "video/x-matroska" => "matroska",
        "video/x-msvideo" => "avi",
        "video/mpeg" => "mpeg",
        _ => return None,
    })
}

/// The frames `ffmpeg` drew at `moments`, in order, each with its second; empty without one on the PATH.
pub async fn ffmpeg(path: &str, mime: &str, moments: &[f64]) -> Vec<(f64, Vec<u8>)> {
    let Some(demuxer) = demuxer(mime) else {
        return Vec::new();
    };
    let env = spawn_env_base().await;
    let path_env = env.get("PATH").cloned().unwrap_or_default();
    let found = tokio::task::spawn_blocking(move || {
        let (name, extra): (&str, &[&str]) = if cfg!(windows) {
            ("ffmpeg.exe", &[])
        } else {
            (
                "ffmpeg",
                &["/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg"],
            )
        };
        let extra: Vec<String> = extra.iter().map(|path| (*path).to_owned()).collect();
        find_on_path(&[name.to_owned()], &path_env, host_platform(), &extra)
    });
    let Some(bin) = found.await.ok().flatten() else {
        return Vec::new();
    };
    let runner = Runner {
        bin,
        args: Vec::new(),
        env: BTreeMap::new(),
        spawn_env: true,
        timeout_ms: ONE.as_millis() as u64,
        max_bytes: FRAME_BYTES,
        env_defaults: BTreeMap::new(),
        env_unset: Vec::new(),
        below_normal: false,
    };
    let exec = Exec::new(runner, Scope::detached(), "ffmpeg");
    let (exec, input) = (&exec, &format!("file:{path}"));
    let cwd = std::env::temp_dir().to_string_lossy().into_owned();
    let cwd = &cwd;
    let mut frames = Vec::new();
    let mut drawing = std::pin::pin!(
        stream::iter(moments.iter().copied())
            .map(|second| async move {
                let at = format!("{second:.3}");
                let scale = format!(
                    "scale='min(iw,{FRAME_SIDE})':'min(ih,{FRAME_SIDE})':force_original_aspect_ratio=decrease"
                );
                let args = [
                    "-nostdin", "-hide_banner", "-v", "error", "-threads", "2",
                    "-protocol_whitelist", "file,pipe", "-f", demuxer, "-ss", &at, "-i", input,
                    "-frames:v", "1", "-an", "-sn", "-dn", "-vf", &scale,
                    "-c:v", "mjpeg", "-q:v", "3", "-f", "image2pipe", "pipe:1",
                ];
                let output = exec
                    .run_in(&SLOTS, &|| {}, cwd, &args, Opts::default())
                    .await
                    .ok()?;
                (!output.truncated && output.stdout.starts_with(b"\xff\xd8"))
                    .then_some((second, output.stdout))
            })
            .buffered(RUNNING)
    );
    let _ = tokio::time::timeout(ALL, async {
        while let Some(frame) = drawing.next().await {
            frames.extend(frame);
        }
    })
    .await;
    frames
}

/// Columns, rows and the cell of the grid that shows `count` frames of `width`×`height` largest inside `side`.
fn grid(count: u32, width: u32, height: u32, side: u32) -> (u32, u32, u32, u32) {
    let mut best = (1, count, 1, 1);
    let mut area = 0.0;
    for columns in 1..=count {
        let rows = count.div_ceil(columns);
        let room = |cells: u32| f64::from(side.saturating_sub(GAP * (cells - 1)) / cells);
        let scale = (room(columns) / f64::from(width))
            .min(room(rows) / f64::from(height))
            .min(1.0);
        // Equal room: the wider sheet reads as a row.
        if scale >= area {
            area = scale;
            let cell = |length: u32| ((f64::from(length) * scale) as u32).max(1);
            best = (columns, rows, cell(width), cell(height));
        }
    }
    best
}

/// The frames as one picture, left to right and top to bottom; None when none of them decodes.
pub fn sheet(frames: &[Vec<u8>], fit: Fit) -> Option<Picture> {
    let mut decoded = Vec::new();
    for frame in frames.iter().take(MOMENTS) {
        let format = image::guess_format(frame)
            .ok()
            .filter(|format| matches!(format, ImageFormat::Jpeg | ImageFormat::Png))?;
        let mut reader = image::ImageReader::with_format(Cursor::new(frame), format);
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(FRAME_SIDE * 2);
        limits.max_image_height = Some(FRAME_SIDE * 2);
        limits.max_alloc = Some(64 * 1024 * 1024);
        reader.limits(limits);
        if let Ok(image) = reader.decode() {
            decoded.push(image);
        }
    }
    let first = decoded.first()?;
    let (columns, rows, width, height) = grid(
        decoded.len() as u32,
        first.width(),
        first.height(),
        fit.side,
    );
    let mut sheet = RgbImage::from_pixel(
        columns * width + GAP * (columns - 1),
        rows * height + GAP * (rows - 1),
        Rgb([24, 24, 24]),
    );
    for (index, frame) in decoded.into_iter().enumerate() {
        let index = index as u32;
        let cell = picture::opaque(picture::within(frame, width, height));
        let (column, row) = (index % columns, index / columns);
        image::imageops::replace(
            &mut sheet,
            &cell,
            i64::from(column * (width + GAP) + (width - cell.width()) / 2),
            i64::from(row * (height + GAP) + (height - cell.height()) / 2),
        );
    }
    picture::encoded(sheet.into(), fit.bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::DynamicImage;

    fn frame(width: u32, height: u32, shade: u8) -> Vec<u8> {
        let mut png = Vec::new();
        DynamicImage::ImageRgb8(RgbImage::from_pixel(width, height, Rgb([shade; 3])))
            .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
            .unwrap();
        png
    }

    #[test]
    fn a_longer_video_shows_more_moments_spread_over_it() {
        assert_eq!(moments(None), [0.0]);
        assert_eq!(moments(Some(1000)), [0.25, 0.75]);
        assert_eq!(moments(Some(10_000)).len(), 5);
        let hour = moments(Some(3_600_000));
        assert_eq!(hour.len(), MOMENTS);
        assert!(hour.is_sorted() && hour[0] > 0.0 && hour[MOMENTS - 1] < 3600.0);
    }

    #[test]
    fn a_grid_gives_the_frames_the_most_room() {
        let (columns, rows, width, height) = grid(12, 960, 540, 2000);
        assert_eq!((columns, rows), (3, 4));
        assert!(columns * width + GAP * 2 <= 2000 && rows * height + GAP * 3 <= 2000);
        // A phone's upright recording stands side by side.
        assert_eq!(grid(5, 540, 960, 2000), (3, 2, 540, 960));
        assert_eq!(grid(1, 640, 360, 2000), (1, 1, 640, 360));
    }

    #[test]
    fn a_sheet_lays_the_frames_out_in_reading_order() {
        let frames = [frame(160, 90, 0), frame(160, 90, 120), frame(160, 90, 240)];
        let fit = Fit {
            side: 326,
            bytes: 1024 * 1024,
        };
        let sheet = sheet(&frames, fit).unwrap();
        assert_eq!((sheet.width, sheet.height), (326, 186));
        let shown = image::load_from_memory(&sheet.bytes).unwrap().into_rgb8();
        for (x, y, shade) in [(80, 45, 0u8), (246, 45, 120), (80, 141, 240)] {
            assert!(shown.get_pixel(x, y)[0].abs_diff(shade) < 8, "{x},{y}");
        }
        assert_eq!(super::sheet(&[b"nothing".to_vec()], fit), None);
        assert_eq!(super::sheet(&[], fit), None);
    }

    #[test]
    fn only_a_known_container_reaches_ffmpeg() {
        assert_eq!(demuxer("video/mp4"), Some("mov"));
        assert_eq!(demuxer("video/webm"), Some("matroska"));
        assert_eq!(demuxer("application/vnd.apple.mpegurl"), None);
    }
}
