//! The computer's own thumbnail of a file that carries no picture of its own (a legacy Office or Hangul file, a HEIC
//! photo, a deck saved without one: `Preview::os_thumbnail`), for an attachment card read on this computer or for a
//! paired device whose tab runs here. The shell draws it (`fs.osThumbnail` on its port: Quick Look on macOS, the
//! shell's thumbnail handlers on Windows; the file's real thumbnail as a PNG, never its type's icon), and the card's
//! JPEG is made from that as from a picture the file carries (`preview::os_thumbnail_picture`, on the pool).
//!
//! What a chat full of attachments can cost is bounded here: at most [`RUNNING`] asks are out at once (a card waits at
//! most [`QUEUE`] for its turn), each is given up after [`ASK`] (the shell gives up on the thumbnailer itself sooner),
//! and a file the shell could not draw (no thumbnail, too slow, an answer that does not decode) is not asked for again
//! for [`FORGET`] while its size and time stay the same, so scrolling back over the same cards draws nothing twice. A
//! shell that is not attached, went away or had no turn free says nothing of the file and is not remembered.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use momo_base::relock::Relock;
use serde_json::{Value, json};
use tokio::sync::Semaphore;

use crate::fs::preview::{THUMBNAIL_HEIGHT, THUMBNAIL_WIDTH, os_thumbnail_picture};
use crate::server::Fault;

/// Asks out at once: the shell draws as many at a time, each holding a thumbnailer and a decoded bitmap.
const RUNNING: usize = 2;
/// How long a card waits for its turn before it shows without the picture (and asks again the next time).
const QUEUE: Duration = Duration::from_secs(10);
/// One ask, past the shell's own bound on the thumbnailer (`tauri-shell/src/os_thumbnail.rs`: 2.5 s, after at most
/// 1 s for its turn).
const ASK: Duration = Duration::from_secs(5);
/// How long a file the shell could not draw is left alone.
const FORGET: Duration = Duration::from_secs(5 * 60);
/// Files remembered that way; past it the expired ones go, then the oldest.
const MISSES_KEPT: usize = 512;

static TURNS: Semaphore = Semaphore::const_new(RUNNING);
static MISSES: LazyLock<Mutex<Misses>> = LazyLock::new(Mutex::default);

/// A file as the card measured it: another size or time is another picture.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Key {
    path: String,
    size: u64,
    mtime: u64,
}

/// The files the shell could not draw, and when.
#[derive(Default)]
struct Misses(HashMap<Key, Instant>);

impl Misses {
    fn holds(&mut self, key: &Key, now: Instant) -> bool {
        match self.0.get(key) {
            Some(at) if now.saturating_duration_since(*at) < FORGET => true,
            Some(_) => {
                self.0.remove(key);
                false
            }
            None => false,
        }
    }

    fn note(&mut self, key: Key, now: Instant) {
        if self.0.len() >= MISSES_KEPT && !self.0.contains_key(&key) {
            self.0
                .retain(|_, at| now.saturating_duration_since(*at) < FORGET);
            if self.0.len() >= MISSES_KEPT
                && let Some(oldest) = self
                    .0
                    .iter()
                    .min_by_key(|(_, at)| **at)
                    .map(|(k, _)| k.clone())
            {
                self.0.remove(&oldest);
            }
        }
        self.0.insert(key, now);
    }
}

/// The card's picture the computer draws for the file at `path` (its real path, already checked), whose card `answer`
/// carries its `size` and `mtimeMs`; None when it has none, or not now.
pub(super) async fn url(path: &str, answer: &Value) -> Option<String> {
    let key = Key {
        path: path.to_owned(),
        size: answer["size"].as_u64()?,
        mtime: answer["mtimeMs"].as_f64()?.to_bits(),
    };
    if MISSES.relock().holds(&key, Instant::now()) {
        return None;
    }
    let _turn = tokio::time::timeout(QUEUE, TURNS.acquire())
        .await
        .ok()?
        .ok()?;
    // Another card of the same file may have been refused while this one waited.
    if MISSES.relock().holds(&key, Instant::now()) {
        return None;
    }
    let drawn = match tokio::time::timeout(ASK, drawn(path)).await {
        Ok(Ok(drawn)) => drawn,
        Ok(Err(_)) => return None,
        Err(_) => None,
    };
    if drawn.is_none() {
        MISSES.relock().note(key, Instant::now());
    }
    drawn
}

/// The computer's thumbnail as the PNG it drew, at most `side` pixels; None when it has none, or not now.
pub(super) async fn png(path: &str, side: u32) -> Option<Vec<u8>> {
    let _turn = tokio::time::timeout(QUEUE, TURNS.acquire())
        .await
        .ok()?
        .ok()?;
    tokio::time::timeout(ASK, asked(path, side, side))
        .await
        .ok()?
        .ok()?
}

async fn asked(path: &str, width: u32, height: u32) -> Result<Option<Vec<u8>>, Fault> {
    let answer: Value = crate::ipc::shell_request(
        "fs.osThumbnail",
        &json!({"path": path, "width": width, "height": height}),
    )
    .await?;
    Ok(answer["png"]
        .as_str()
        .and_then(|png| base64::engine::general_purpose::STANDARD.decode(png).ok()))
}

/// The shell's thumbnail as the card's JPEG; a fault only when the shell could not be asked or refused the ask itself
/// (not attached, gone, no turn free).
async fn drawn(path: &str) -> Result<Option<String>, Fault> {
    let Some(png) = asked(path, THUMBNAIL_WIDTH, THUMBNAIL_HEIGHT).await? else {
        return Ok(None);
    };
    Ok(crate::server::on_pool(
        move || os_thumbnail_picture(&png),
        "Drawing the computer's thumbnail panicked",
    )
    .await
    .ok()
    .flatten())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(path: &str) -> Key {
        Key {
            path: path.into(),
            size: 1,
            mtime: 2,
        }
    }

    #[test]
    fn a_miss_is_kept_for_a_while_and_the_list_stays_bounded() {
        let mut misses = Misses::default();
        let start = Instant::now();
        misses.note(key("/a.doc"), start);
        assert!(misses.holds(&key("/a.doc"), start + FORGET / 2));
        assert!(!misses.holds(
            &Key {
                size: 3,
                ..key("/a.doc")
            },
            start
        ));
        assert!(!misses.holds(&key("/a.doc"), start + FORGET));
        assert!(misses.0.is_empty(), "an expired miss is forgotten");

        for n in 0..MISSES_KEPT {
            misses.note(
                key(&format!("/{n}.doc")),
                start + Duration::from_millis(n as u64),
            );
        }
        let later = start + Duration::from_secs(1);
        misses.note(key("/new.doc"), later);
        assert_eq!(misses.0.len(), MISSES_KEPT);
        assert!(!misses.holds(&key("/0.doc"), later), "the oldest went");
        assert!(misses.holds(&key("/1.doc"), later));
        assert!(misses.holds(&key("/new.doc"), later));

        // Past the bound, the expired ones go first.
        let much_later = start + FORGET + Duration::from_secs(2);
        misses.note(key("/newest.doc"), much_later);
        assert_eq!(misses.0.len(), 1);
    }
}
