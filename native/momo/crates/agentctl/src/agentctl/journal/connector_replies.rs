//! A bot's connector replies (`momo_bot reply`), recorded by what they post so a reply asked again (a retried tool
//! call, the same run after a crash or a relaunch) posts at most once. `begin` before the post, `posted` after it,
//! `failed` when the service refused it: a reply whose post began and never finished (Momo stopped during it) is
//! neither posted again nor forgotten until its time runs out, because nobody can tell whether it went out.
//!
//! Kept in `<userData>/connector-replies.json` beside `items.json` (mode 0600; memory only without a file): each row
//! is the reply's key (a hash of the bot, the place and the text: no words of the reply are written), the place it
//! went, when and whether it was posted. Rows older than `REPLY_RECEIPT_TTL_MS` go, then the oldest past
//! `REPLY_RECEIPTS_MAX`.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{Clock, system_clock, write_text};

pub const REPLY_RECEIPTS_MAX: usize = 1000;
pub const REPLY_RECEIPT_TTL_MS: f64 = 14.0 * 24.0 * 60.0 * 60_000.0;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Receipt {
    key: String,
    to: String,
    at: f64,
    posted: bool,
}

/// What `begin` found.
#[derive(Debug, PartialEq, Eq)]
pub enum Begun {
    /// A new reply: its receipt is on disk, the post may go.
    Fresh,
    /// The same reply was posted already.
    Posted,
    /// The same reply's post began and never finished: it may have gone out.
    Unsure,
}

pub struct ReplyReceipts {
    file: Option<PathBuf>,
    rows: Vec<Receipt>,
    unreadable: bool,
    clock: Clock,
}

impl ReplyReceipts {
    pub fn new(file: Option<PathBuf>) -> Self {
        Self::with_clock(file, system_clock())
    }

    pub fn with_clock(file: Option<PathBuf>, clock: Clock) -> Self {
        // An unreadable journal may contain a pending or completed post. Treat it as
        // unknown instead of replacing it with an empty history on the next send.
        let loaded = match file.as_deref().map(std::fs::read) {
            None => Some(Vec::new()),
            Some(Err(error)) if error.kind() == std::io::ErrorKind::NotFound => Some(Vec::new()),
            Some(Err(_)) => None,
            Some(Ok(bytes)) => serde_json::from_slice::<Vec<Receipt>>(&bytes).ok(),
        };
        let mut receipts = ReplyReceipts {
            file,
            clock,
            unreadable: loaded.is_none(),
            rows: loaded.unwrap_or_default(),
        };
        receipts.age();
        receipts
    }

    /// A reply's key: the bot, the place and the text, hashed.
    pub fn key(bot: &str, to: &str, text: &str) -> String {
        let mut hash = Sha256::new();
        for part in [bot, to, text.trim()] {
            hash.update((part.len() as u64).to_be_bytes());
            hash.update(part.as_bytes());
        }
        crate::hex(&hash.finalize())
    }

    fn age(&mut self) {
        let now = (self.clock)();
        self.rows.retain(|row| now - row.at < REPLY_RECEIPT_TTL_MS);
        let over = self.rows.len().saturating_sub(REPLY_RECEIPTS_MAX);
        self.rows.drain(..over);
    }

    fn save(&self) -> Result<(), String> {
        if self.unreadable {
            return Err("Could not verify earlier connector replies".into());
        }
        let Some(file) = &self.file else {
            return Ok(());
        };
        let rows: Vec<serde_json::Value> = self
            .rows
            .iter()
            .filter_map(|row| serde_json::to_value(row).ok())
            .collect();
        write_text(file, &super::stringify(rows), Some(0o600))
    }

    /// Check before raising an approval. Only begin() reserves the post.
    pub fn status(&mut self, key: &str) -> Begun {
        if self.unreadable {
            return Begun::Unsure;
        }
        self.age();
        match self.rows.iter().find(|row| row.key == key) {
            None => Begun::Fresh,
            Some(row) if row.posted => Begun::Posted,
            Some(_) => Begun::Unsure,
        }
    }

    /// Before a post: a reply already posted or begun answers so; a new one is recorded (on disk before it returns,
    /// so a crash during the post leaves it `Unsure`, never fresh again).
    pub fn begin(&mut self, key: &str, to: &str) -> Result<Begun, String> {
        let status = self.status(key);
        if status != Begun::Fresh {
            return Ok(status);
        }
        self.rows.push(Receipt {
            key: key.to_owned(),
            to: to.to_owned(),
            at: (self.clock)(),
            posted: false,
        });
        if let Err(error) = self.save() {
            self.rows.retain(|row| row.key != key);
            return Err(error);
        }
        Ok(Begun::Fresh)
    }

    /// The post went out.
    pub fn posted(&mut self, key: &str) -> Result<(), String> {
        if let Some(row) = self.rows.iter_mut().find(|row| row.key == key) {
            row.posted = true;
        }
        self.save()
    }

    /// The service refused the post: nothing went out, so the same reply may be tried again.
    pub fn failed(&mut self, key: &str) -> Result<(), String> {
        self.rows.retain(|row| row.key != key);
        self.save()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    fn clock(at: &Arc<AtomicU64>) -> Clock {
        let at = Arc::clone(at);
        Arc::new(move || at.load(Ordering::SeqCst) as f64)
    }

    #[test]
    fn messenger_routine_never_replaces_an_unreadable_post_history() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("connector-replies.json");
        for invalid in ["[", "[{}]"] {
            std::fs::write(&file, invalid).unwrap();
            let mut journal = ReplyReceipts::new(Some(file.clone()));
            assert_eq!(journal.begin("key", "place"), Ok(Begun::Unsure));
            assert_eq!(std::fs::read_to_string(&file).unwrap(), invalid);
        }
    }

    #[test]
    fn a_reply_posts_once_across_a_relaunch_and_an_unfinished_one_never_again() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("connector-replies.json");
        let at = Arc::new(AtomicU64::new(1_000));
        let key = ReplyReceipts::key("bot-ada", "github:o/r#4", "Fixed in #5.");
        // The same words from another bot or to another place are another reply.
        assert_ne!(
            key,
            ReplyReceipts::key("bot-bob", "github:o/r#4", "Fixed in #5.")
        );
        assert_ne!(
            key,
            ReplyReceipts::key("bot-ada", "github:o/r#5", "Fixed in #5.")
        );
        let mut receipts = ReplyReceipts::with_clock(Some(file.clone()), clock(&at));
        assert_eq!(receipts.begin(&key, "github:o/r#4"), Ok(Begun::Fresh));
        receipts.posted(&key).unwrap();
        let written = std::fs::read_to_string(&file).unwrap();
        assert!(
            !written.contains("Fixed"),
            "no words of the reply: {written}"
        );
        // A retried call after a relaunch finds it posted.
        let mut receipts = ReplyReceipts::with_clock(Some(file.clone()), clock(&at));
        assert_eq!(receipts.begin(&key, "github:o/r#4"), Ok(Begun::Posted));
        // A post that began and never finished (a crash during it) is never posted again by a retry.
        let other = ReplyReceipts::key("bot-ada", "slack:a/C1/1.2", "On it.");
        assert_eq!(receipts.begin(&other, "slack:a/C1/1.2"), Ok(Begun::Fresh));
        let mut receipts = ReplyReceipts::with_clock(Some(file.clone()), clock(&at));
        assert_eq!(receipts.begin(&other, "slack:a/C1/1.2"), Ok(Begun::Unsure));
        // A refused post went nowhere: it may be tried again.
        let refused = ReplyReceipts::key("bot-ada", "linear:l/i1", "Done.");
        assert_eq!(receipts.begin(&refused, "linear:l/i1"), Ok(Begun::Fresh));
        receipts.failed(&refused).unwrap();
        assert_eq!(receipts.begin(&refused, "linear:l/i1"), Ok(Begun::Fresh));
        // After its time a receipt goes.
        at.fetch_add(REPLY_RECEIPT_TTL_MS as u64, Ordering::SeqCst);
        let mut receipts = ReplyReceipts::with_clock(Some(file), clock(&at));
        assert_eq!(receipts.begin(&key, "github:o/r#4"), Ok(Begun::Fresh));
    }
}
