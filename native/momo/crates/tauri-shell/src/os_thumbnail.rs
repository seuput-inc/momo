//! `fs.osThumbnail` (core → shell port, PROTOCOL.md): the computer's own thumbnail of a file that carries no picture
//! of its own (a legacy Office or Hangul file, a HEIC photo, a deck saved without one), for the attachment card the
//! core draws from it (`core/src/ipc/fs/os_thumbnail.rs`). Quick Look's `QLThumbnailGenerator` on macOS
//! (`sys_mac/thumbnail.rs`), the shell's `IShellItemImageFactory` on Windows (`sys/thumbnail.rs`), nothing elsewhere.
//! Only the file's real thumbnail is asked for, never its type's icon: a file the system cannot draw answers `null`
//! and its card stays a chip.
//!
//! Answered on a blocking worker, never the UI thread: `{png}` (base64) that fits the asked box, or `null` (no
//! thumbnail, a missing file, a folder, a refusal, a thumbnailer that failed or took longer than [`TIMEOUT`]). At most
//! [`RUNNING`] are drawn at once; an ask that finds no turn free within [`TURN_WAIT`] fails `busy` (nothing about the
//! file, so the core does not remember it). A Windows thumbnailer that never returns keeps its turn until it does,
//! so a stuck one never adds threads past that bound.

use std::sync::{Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::{Value, json};

use crate::wire::WireError;

/// How long the system's thumbnailer may take for one file.
const TIMEOUT: Duration = Duration::from_millis(2500);
/// How long an ask waits for a turn.
const TURN_WAIT: Duration = Duration::from_secs(1);
/// Thumbnails drawn at once.
const RUNNING: usize = 2;
/// The largest box an ask may name (the card asks 480×300).
const MAX_SIDE: u64 = 1024;
/// The most frames of a video one ask names, and how long all of them may take.
const MAX_FRAMES: usize = 16;
#[cfg(target_os = "macos")]
const FRAMES_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) fn ask(params: &Value) -> Result<Value, WireError> {
    let path = params["path"]
        .as_str()
        .ok_or_else(|| WireError::invalid("fs.osThumbnail needs a path"))?;
    let side = |key: &str| {
        params[key]
            .as_u64()
            .filter(|side| (1..=MAX_SIDE).contains(side))
            .map(|side| side as u32)
            .ok_or_else(|| {
                WireError::invalid(format!("fs.osThumbnail needs a {key} of 1 to {MAX_SIDE}"))
            })
    };
    let (width, height) = (side("width")?, side("height")?);
    if !drawable(path) {
        return Ok(Value::Null);
    }
    let turn = TURNS
        .take(TURN_WAIT)
        .ok_or_else(|| WireError::new("busy", "every thumbnail turn is taken"))?;
    Ok(match native(path, width, height, turn, TIMEOUT) {
        Some(png) => json!({"png": base64::engine::general_purpose::STANDARD.encode(png)}),
        None => Value::Null,
    })
}

/// `fs.videoFrames`: the frames of a video at the asked seconds, for the sheet the core shows a model when the
/// computer has no `ffmpeg` (`core/src/ipc/fs/video.rs`): `{frames: [{at, jpeg}]}` in order, each within `side`
/// pixels, those the system could draw within [`FRAMES_TIMEOUT`]. Only macOS has a system decoder this shell asks.
pub(crate) fn frames(params: &Value) -> Result<Value, WireError> {
    let path = params["path"]
        .as_str()
        .ok_or_else(|| WireError::invalid("fs.videoFrames needs a path"))?;
    let side = params["side"]
        .as_u64()
        .filter(|side| (1..=MAX_SIDE).contains(side))
        .ok_or_else(|| WireError::invalid("fs.videoFrames needs a side"))?;
    let at = params["at"]
        .as_array()
        .filter(|at| (1..=MAX_FRAMES).contains(&at.len()))
        .and_then(|at| {
            at.iter()
                .map(|at| at.as_f64().filter(|at| (0.0..1e9).contains(at)))
                .collect::<Option<Vec<_>>>()
        })
        .ok_or_else(|| WireError::invalid("fs.videoFrames needs moments"))?;
    if !cfg!(target_os = "macos") || !drawable(path) {
        return Ok(json!({"frames": []}));
    }
    let turn = FRAME_TURNS
        .take(TURN_WAIT)
        .ok_or_else(|| WireError::new("busy", "another video is being read"))?;
    let frames: Vec<Value> = native_frames(path, at, side as u32, turn)
        .into_iter()
        .map(|(at, jpeg)| {
            json!({"at": at, "jpeg": base64::engine::general_purpose::STANDARD.encode(jpeg)})
        })
        .collect();
    Ok(json!({ "frames": frames }))
}

#[cfg(target_os = "macos")]
fn native_frames(path: &str, at: Vec<f64>, side: u32, turn: Turn<'static>) -> Vec<(f64, Vec<u8>)> {
    crate::sys_mac::video_frames::within(path, at, side, FRAMES_TIMEOUT, turn)
}

#[cfg(not(target_os = "macos"))]
fn native_frames(_: &str, _: Vec<f64>, _: u32, _: Turn<'static>) -> Vec<(f64, Vec<u8>)> {
    Vec::new()
}

/// A file the system may be asked to draw: an absolute local path (never a share: the core refused those already,
/// and opening one makes Windows sign in there) that is a file now.
fn drawable(path: &str) -> bool {
    let local = !path.contains('\0')
        && !(path.starts_with(['/', '\\']) && path[1..].starts_with(['/', '\\']))
        && std::path::Path::new(path).is_absolute();
    local && std::fs::metadata(path).is_ok_and(|meta| meta.is_file())
}

/// The turns thumbnails are drawn in: at most `running` at once.
struct Turns {
    running: usize,
    taken: Mutex<usize>,
    freed: Condvar,
}

static TURNS: Turns = Turns::new(RUNNING);
/// One video is decoded at a time.
static FRAME_TURNS: Turns = Turns::new(1);

impl Turns {
    const fn new(running: usize) -> Turns {
        Turns {
            running,
            taken: Mutex::new(0),
            freed: Condvar::new(),
        }
    }

    /// A turn, waiting at most `wait` for one to be given back.
    fn take(&self, wait: Duration) -> Option<Turn<'_>> {
        let until = Instant::now() + wait;
        let mut taken = self.taken.lock().unwrap_or_else(PoisonError::into_inner);
        while *taken >= self.running {
            let left = until.checked_duration_since(Instant::now())?;
            taken = self
                .freed
                .wait_timeout(taken, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        *taken += 1;
        Some(Turn(self))
    }
}

/// A turn, given back when dropped.
struct Turn<'a>(&'a Turns);

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        *self.0.taken.lock().unwrap_or_else(PoisonError::into_inner) -= 1;
        self.0.freed.notify_one();
    }
}

/// Quick Look answers on a queue of its own; the request is cancelled when it is late.
#[cfg(target_os = "macos")]
fn native(
    path: &str,
    width: u32,
    height: u32,
    turn: Turn<'static>,
    timeout: Duration,
) -> Option<Vec<u8>> {
    let png = crate::sys_mac::thumbnail::png(path, width, height, timeout);
    drop(turn);
    png
}

/// The shell's thumbnailer runs on a thread of its own, in its own COM apartment. A handler that does not come back
/// within `timeout` is left to finish there, holding its turn.
#[cfg(windows)]
fn native(
    path: &str,
    width: u32,
    height: u32,
    turn: Turn<'static>,
    timeout: Duration,
) -> Option<Vec<u8>> {
    let (sent, answer) = std::sync::mpsc::sync_channel(1);
    let path = path.to_owned();
    std::thread::Builder::new()
        .name("os-thumbnail".into())
        .spawn(move || {
            let _turn = turn;
            let png = crate::sys::thumbnail::bgra(&path, width, height).and_then(|(bgra, w, h)| {
                crate::frame::encode(&bgra, w, h, crate::frame::Format::Png, 0, None)
                    .ok()
                    .map(|(png, _, _)| png)
            });
            let _ = sent.send(png);
        })
        .ok()?;
    answer.recv_timeout(timeout).ok().flatten()
}

#[cfg(not(any(target_os = "macos", windows)))]
fn native(_: &str, _: u32, _: u32, _: Turn<'static>, _: Duration) -> Option<Vec<u8>> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_absolute_local_file_is_drawn() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("deck.ppt");
        std::fs::write(&file, b"deck").unwrap();
        assert!(drawable(file.to_str().unwrap()));
        assert!(!drawable(dir.path().to_str().unwrap()));
        assert!(!drawable(dir.path().join("gone.ppt").to_str().unwrap()));
        assert!(!drawable("deck.ppt"));
        assert!(!drawable("//server/share/deck.ppt"));
        assert!(!drawable(r"\\server\share\deck.ppt"));
        assert!(!drawable("/tmp/a\0b"));
    }

    #[test]
    fn a_malformed_ask_is_refused_and_a_missing_file_answers_nothing() {
        for params in [
            json!({}),
            json!({"path": "/a.ppt", "height": 300}),
            json!({"path": "/a.ppt", "width": 0, "height": 300}),
            json!({"path": "/a.ppt", "width": 480, "height": 4096}),
        ] {
            assert_eq!(ask(&params).unwrap_err().code, "invalid", "{params}");
        }
        let dir = tempfile::tempdir().unwrap();
        let gone = dir.path().join("gone.ppt");
        let params = json!({"path": gone, "width": 480, "height": 300});
        assert_eq!(ask(&params).unwrap(), Value::Null);
    }

    #[test]
    fn frames_need_bounded_moments_and_a_file() {
        for params in [
            json!({"path": "/a.mp4", "side": 960, "at": []}),
            json!({"path": "/a.mp4", "side": 960, "at": [-1.0]}),
            json!({"path": "/a.mp4", "side": 9600, "at": [0.0]}),
            json!({"path": "/a.mp4", "side": 960, "at": vec![0.0; MAX_FRAMES + 1]}),
        ] {
            assert_eq!(frames(&params).unwrap_err().code, "invalid", "{params}");
        }
        let gone = json!({"path": "/gone/a.mp4", "side": 960, "at": [0.0]});
        assert_eq!(frames(&gone).unwrap(), json!({"frames": []}));
    }

    #[test]
    fn turns_are_bounded_and_given_back() {
        static TWO: Turns = Turns::new(2);
        let first = TWO.take(Duration::ZERO).unwrap();
        let second = TWO.take(Duration::ZERO).unwrap();
        assert!(TWO.take(Duration::from_millis(20)).is_none());
        let waiting = std::thread::spawn(|| TWO.take(Duration::from_secs(10)).is_some());
        drop(first);
        assert!(waiting.join().unwrap());
        drop(second);
        let again = [TWO.take(Duration::ZERO), TWO.take(Duration::ZERO)];
        assert!(again.iter().all(Option::is_some));
    }
}
