//! A private record per skill. An outcome never dirties a checkout or exports
//! failure details with a bot. A proposed revision becomes visible only when the
//! atomic SKILL.md replacement has landed, even across a crash between writes.
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Fail, R, bot_files};
use crate::agentctl::journal::{attachments::sha256_hex, write_text};
use crate::disk::saves::{remove_kept, waiting_content};

pub(crate) struct Store {
    dir: Option<PathBuf>,
    volatile: HashMap<String, History>,
    snapshots: HashMap<String, String>,
    pub(super) index: super::routing::Index,
}

impl Store {
    pub(crate) fn new(items: Option<&Path>) -> Self {
        Self {
            dir: items.map(|p| p.with_file_name("skill-history")),
            volatile: HashMap::new(),
            snapshots: HashMap::new(),
            index: Default::default(),
        }
    }

    fn file(key: &str) -> String {
        format!("{}.json", sha256_hex(key.as_bytes()))
    }

    fn path(&self, key: &str) -> R<Option<PathBuf>> {
        self.dir
            .as_ref()
            .map(|dir| bot_files::inside(dir, &Self::file(key)))
            .transpose()
    }

    pub(super) fn load(&mut self, key: &str, content: &str, pin: bool) -> R<History> {
        let mut history = match &self.dir {
            None => self.volatile.get(key).cloned().unwrap_or_default(),
            Some(dir) => {
                let file = Self::file(key);
                let bytes = match waiting_content(&dir.join(&file)) {
                    Some(bytes) => Some(bytes),
                    None => bot_files::read_text(dir, &file)?.map(String::into_bytes),
                };
                bytes
                    .map(|data| serde_json::from_slice(&data))
                    .transpose()
                    .map_err(|e| Fail::other(format!("Invalid skill history: {e}")))?
                    .unwrap_or_default()
            }
        };
        let digest = sha256_hex(content.as_bytes());
        if let Some(next) = history.pending.take().filter(|next| next.digest == digest) {
            history.commit(next);
        }
        if history.current.digest != digest {
            // Seeded, imported or edited by hand. Do not carry a streak
            // across a change to the actual instructions.
            let next = history.revision(content, "external", None, None)?;
            history.commit(next);
            // Pin a hand-written revision when viewed, so a second
            // manual edit invalidates this version before a patch.
            if pin {
                self.save(key, &history)?;
            }
        }
        Ok(history)
    }

    pub(super) fn save(&mut self, key: &str, history: &History) -> R<()> {
        if let Some(path) = self.path(key)? {
            let text = serde_json::to_string(history).map_err(|e| Fail::other(e.to_string()))?;
            write_text(&path, &text, Some(0o600)).map_err(Fail::other)?;
        } else {
            self.volatile.insert(key.to_owned(), history.clone());
        }
        Ok(())
    }

    // Snapshots are private, bounded by the same 31 revisions as the journal.
    // Keep them out of history JSON (a single Markdown file may fill FILE_MAX).
    fn snapshot(key: &str, digest: &str) -> String {
        format!("{}.md", sha256_hex(format!("{key}:{digest}").as_bytes()))
    }

    pub(super) fn archive(&mut self, key: &str, history: &History, content: &str) -> R<()> {
        let file = Self::snapshot(key, history.digest());
        if let Some(dir) = &self.dir {
            write_text(&bot_files::inside(dir, &file)?, content, Some(0o600))
                .map_err(Fail::other)?;
        } else {
            self.snapshots.insert(file, content.to_owned());
        }
        Ok(())
    }

    fn forget_snapshot(&mut self, key: &str, digest: &str) -> R<()> {
        let file = Self::snapshot(key, digest);
        if let Some(dir) = &self.dir {
            remove_kept(&bot_files::inside(dir, &file)?).map_err(|e| Fail::other(e.to_string()))?;
        } else {
            self.snapshots.remove(&file);
        }
        Ok(())
    }

    pub(super) fn restore(&self, key: &str, history: &History, version: u32) -> R<String> {
        let rev = history
            .previous
            .iter()
            .find(|r| r.version == version)
            .ok_or_else(|| Fail::Tool("Unknown version.".into()))?;
        self.read_snapshot(key, rev)
    }

    fn read_snapshot(&self, key: &str, rev: &Revision) -> R<String> {
        let file = Self::snapshot(key, &rev.digest);
        let body = if let Some(dir) = &self.dir {
            match waiting_content(&dir.join(&file)) {
                Some(data) => String::from_utf8(data).ok(),
                None => bot_files::read_text(dir, &file)?,
            }
        } else {
            self.snapshots.get(&file).cloned()
        };
        body.filter(|text| sha256_hex(text.as_bytes()) == rev.digest)
            .ok_or_else(|| Fail::Tool("Snapshot unavailable.".into()))
    }

    pub(super) fn versions(&self, key: &str, history: &History) -> Vec<Value> {
        history
            .previous
            .iter()
            .rev()
            .map(|rev| {
                let available = self.read_snapshot(key, rev).is_ok();
                json!({
                    "version": rev.version, "available": available, "at": rev.at_ms,
                    "successes": rev.counts.successes, "failures": rev.counts.failures
                })
            })
            .collect()
    }

    pub(super) fn remove_snapshots(&mut self, key: &str, history: &History) -> R<()> {
        for r in history.previous.iter().chain([&history.current]) {
            self.forget_snapshot(key, &r.digest)?;
        }
        Ok(())
    }

    pub(super) fn prune_snapshot(&mut self, key: &str, history: &History) {
        if let Some(old) = history
            .previous
            .first()
            .filter(|_| history.previous.len() == 31)
            && !history.previous[1..]
                .iter()
                .chain([&history.current])
                .any(|r| r.digest == old.digest)
        {
            let _ = self.forget_snapshot(key, &old.digest);
        }
    }

    pub(super) fn remove(&mut self, key: &str) -> R<()> {
        if let Some(path) = self.path(key)? {
            remove_kept(&path).map_err(|e| {
                Fail::other(format!("Skill deleted but history removal failed: {e}"))
            })?;
        } else {
            self.volatile.remove(key);
        }
        Ok(())
    }
}

#[derive(Default, Clone, Serialize, Deserialize)]
pub(super) struct History {
    #[serde(default)]
    generated: bool,
    current: Revision,
    previous: Vec<Revision>,
    pending: Option<Revision>,
    total: Counts,
    streak: u64,
    last_failure: Option<String>,
}

#[derive(Default, Clone, Serialize, Deserialize)]
pub(super) struct Revision {
    version: u32,
    digest: String,
    action: String,
    at_ms: Option<u64>,
    reason: Option<String>,
    counts: Counts,
}

#[derive(Default, Clone, Serialize, Deserialize)]
struct Counts {
    successes: u64,
    failures: u64,
    tokens_saved: u64,
}

impl Counts {
    fn record(&mut self, success: bool, saved: u64) {
        let count = if success {
            &mut self.successes
        } else {
            &mut self.failures
        };
        *count = count.saturating_add(1);
        self.tokens_saved = self.tokens_saved.saturating_add(saved);
    }

    fn uses(&self) -> u64 {
        self.successes.saturating_add(self.failures)
    }

    fn rate(&self) -> Option<f64> {
        (self.uses() > 0).then(|| self.successes as f64 / self.uses() as f64)
    }
}

impl History {
    pub(super) fn success_rate(&self) -> Option<f64> {
        self.current.counts.rate()
    }

    fn generated(&self) -> bool {
        // Older histories have no origin field. Preserve it before the first revision ages out.
        self.generated || self.previous.first().unwrap_or(&self.current).action == "create"
    }

    pub(super) fn digest(&self) -> &str {
        &self.current.digest
    }

    pub(super) fn owner_summary(&self, name: &str, enabled: bool) -> Value {
        json!({
            "name": name, "digest": self.digest(), "generated": self.generated(),
            "version": self.version(), "successes":self.total.successes,"failures":self.total.failures,
            "learned":self.generated() || self.previous.iter().chain([&self.current]).any(|r|r.action=="patch"),
            "enabled": enabled, "uses": self.total.uses(), "successRate": self.total.rate()
        })
    }

    pub(super) fn preview(&self, body: &str) -> Value {
        let lines = body.lines().map(String::from).collect::<Vec<_>>();
        // Mask the whole file before the router separates metadata from the body.
        let masked = crate::redact::secret_lines(&lines).join("\n");
        let content = super::routing::Document::parse(&masked).body;
        let patches = self
            .previous
            .iter()
            .chain([&self.current])
            .rev()
            .filter(|rev| rev.action == "patch")
            .map(|rev| {
                let reason = rev.reason.as_deref().map(|text| {
                    let lines = text.lines().map(String::from).collect::<Vec<_>>();
                    super::super::one_line(&crate::redact::secret_lines(&lines).join(" "), 240)
                });
                json!({"version": rev.version, "at": rev.at_ms, "reason": reason})
            })
            .collect::<Vec<_>>();
        json!({"content": content, "patches": patches})
    }

    pub(super) fn version(&self) -> u32 {
        self.current.version
    }

    pub(super) fn revision(
        &self,
        content: &str,
        action: &str,
        at_ms: Option<u64>,
        reason: Option<String>,
    ) -> R<Revision> {
        Ok(Revision {
            version: self
                .version()
                .checked_add(1)
                .ok_or_else(|| Fail::other("Skill version exhausted"))?,
            digest: sha256_hex(content.as_bytes()),
            action: action.to_owned(),
            at_ms,
            reason,
            counts: Counts::default(),
        })
    }

    pub(super) fn stage(&mut self, next: Revision) {
        self.pending = Some(next);
    }

    pub(super) fn commit_staged(&mut self) {
        let next = self.pending.take().expect("staged skill revision");
        self.commit(next);
    }

    fn commit(&mut self, next: Revision) {
        self.generated = self.generated() || next.action == "create";
        let old = std::mem::replace(&mut self.current, next);
        if old.version != 0 {
            self.previous.push(old);
            if self.previous.len() > 31 {
                self.previous.remove(0);
            }
        }
        self.streak = 0;
    }

    pub(super) fn record(&mut self, success: bool, saved: u64, reason: Option<String>) {
        self.total.record(success, saved);
        self.current.counts.record(success, saved);
        if success {
            self.streak = 0;
        } else {
            self.streak = self.streak.saturating_add(1);
            self.last_failure = reason;
        }
    }

    pub(super) fn describe(&self, name: &str, scope: &str, content: Option<&str>) -> Value {
        // Suggestions only. A recovery or a patch clears the trigger. A poor
        // historical version must not condemn its replacement.
        let trigger = if self.streak >= 5 && self.current.counts.rate().is_some_and(|r| r < 0.25) {
            Some("prune")
        } else if self.streak >= 2 {
            Some("patch")
        } else {
            None
        };
        let mut result = json!({
            "name":name, "scope":scope, "version":self.version(),
            "uses":self.total.uses(), "success_rate":self.total.rate(),
            "successes":self.total.successes,"failures":self.total.failures,"tokens_saved":self.total.tokens_saved,
            "consecutive_failures":self.streak,"trigger":trigger
        });
        if content.is_some() || trigger.is_some() {
            result["last_failure"] = json!(self.last_failure);
        }
        if let Some(body) = content {
            result["content"] = json!(body);
            result["history"] = Value::Array(
                self.previous
                    .iter()
                    .chain([&self.current])
                    .map(|rev| json!(rev))
                    .collect(),
            );
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pending_skill_patch_only_counts_if_the_new_markdown_landed() {
        let mut store = Store::new(None);
        let mut history = store.load("key", "before", true).unwrap();
        history.record(false, 0, Some("missing output".into()));
        history.record(false, 0, Some("missing output".into()));
        let revision = history
            .revision("after", "patch", Some(17), Some("missing output".into()))
            .unwrap();
        history.stage(revision);
        store.save("key", &history).unwrap();

        let unchanged = store.load("key", "before", false).unwrap();
        assert_eq!(unchanged.version(), 1);
        assert_eq!(
            unchanged.describe("check", "project", None)["trigger"],
            "patch"
        );
        let patched = store.load("key", "after", false).unwrap();
        assert_eq!(patched.version(), 2);
        assert_eq!(patched.current.at_ms, Some(17));
        assert_eq!(patched.streak, 0);
        assert_eq!(patched.total.failures, 2);
    }

    #[test]
    fn pruning_uses_only_the_current_revision_and_keeps_lifetime_totals() {
        let mut store = Store::new(None);
        let mut history = store.load("key", "first", true).unwrap();
        for _ in 0..10 {
            history.record(true, 2, None);
        }
        for _ in 0..5 {
            history.record(false, 0, Some("fail".into()));
        }
        assert_eq!(history.describe("check", "bot", None)["trigger"], "patch");
        store.save("key", &history).unwrap();
        let mut next = store.load("key", "edited", true).unwrap();
        for _ in 0..5 {
            next.record(false, 0, Some("fail".into()));
        }
        assert_eq!(next.describe("check", "bot", None)["trigger"], "prune");
        assert_eq!(next.total.uses(), 20);
        assert_eq!(next.total.tokens_saved, 20);
    }

    #[test]
    fn version_availability_checks_the_same_content_as_restore() {
        let tmp = tempfile::tempdir().unwrap();
        let mut store = Store::new(Some(&tmp.path().join("items")));
        let first = store.load("key", "before", true).unwrap();
        store.archive("key", &first, "before").unwrap();
        let history = store.load("key", "after", true).unwrap();
        let snapshot = store
            .dir
            .as_ref()
            .unwrap()
            .join(Store::snapshot("key", first.digest()));
        assert_eq!(store.versions("key", &history)[0]["available"], true);
        assert_eq!(store.restore("key", &history, 1).unwrap(), "before");
        std::fs::write(snapshot, "corrupt").unwrap();
        assert_eq!(store.versions("key", &history)[0]["available"], false);
        assert!(store.restore("key", &history, 1).is_err());
    }
}
