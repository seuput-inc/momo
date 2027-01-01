//! A private record per skill. An outcome never dirties a checkout or exports
//! failure details with a bot. A proposed revision becomes visible only when the
//! atomic SKILL.md replacement has landed, even across a crash between writes.
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::super::ReviewTarget;
use super::ledger::Proof;
use super::{
    ControlTab, Fail, R,
    attribution::{Activity, Exposure, Exposures, Uses},
    bot_files,
};
use crate::agentctl::journal::items::EvidenceStatus;
use crate::agentctl::journal::{attachments::sha256_hex, write_text};
use crate::disk::saves::{remove_kept, waiting_content};

// The fallback when no private journal directory is configured must also
// have a memory ceiling, independently of the per-skill revision limit.
#[derive(Default)]
struct Recent<T>(VecDeque<(String, T)>);

impl<T> Recent<T> {
    fn get(&self, key: &str) -> Option<&T> {
        self.0.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    fn remove(&mut self, key: &str) {
        self.0.retain(|(k, _)| k != key);
    }

    fn insert(&mut self, key: String, value: T) {
        self.remove(&key);
        if self.0.len() >= 256 {
            self.0.pop_front();
        }
        self.0.push_back((key, value));
    }
}

pub(crate) struct Store {
    dir: Option<PathBuf>,
    volatile: Recent<History>,
    reviews: Recent<(Option<String>, ReviewTarget)>,
    snapshots: Recent<String>,
    pub(super) uses: Uses,
    pub(super) background: super::review::Background,
    pub(super) index: super::routing::Index,
}

impl Store {
    pub(crate) fn new(items: Option<&Path>) -> Self {
        let dir = items.map(|p| p.with_file_name("skill-history"));
        let uses = dir
            .as_deref()
            .and_then(|dir| {
                Self::read_file(dir, "active.json")
                    .ok()
                    .flatten()
                    .and_then(|bytes| Uses::restore(&bytes))
            })
            .unwrap_or_default();
        Self {
            dir,
            volatile: Default::default(),
            reviews: Recent(VecDeque::new()),
            snapshots: Default::default(),
            index: Default::default(),
            background: Default::default(),
            uses,
        }
    }

    pub(in crate::agentctl::service) fn pin_review(
        &mut self,
        tab: &ControlTab,
        target: &ReviewTarget,
    ) {
        self.reviews.insert(
            tab.tab_id.clone(),
            (
                tab.session_path.clone().filter(|s| !s.is_empty()),
                target.clone(),
            ),
        );
    }

    pub(in crate::agentctl::service) fn review_pin(
        &self,
        tab: &str,
    ) -> Option<(Option<String>, ReviewTarget)> {
        self.reviews.get(tab).cloned()
    }

    pub(in crate::agentctl::service) fn forget_review(&mut self, tab: &str) {
        self.reviews.remove(tab);
    }

    pub(super) fn promote_reviews(&mut self, old: &str, new: &str) {
        for (_, (reviewer, target)) in &mut self.reviews.0 {
            if reviewer.as_deref() == Some(old) {
                *reviewer = Some(new.into());
            }
            target.promote(old, new);
        }
    }

    fn read_file(dir: &Path, file: &str) -> R<Option<Vec<u8>>> {
        match waiting_content(&dir.join(file)) {
            Some(bytes) => Ok(Some(bytes)),
            None => Ok(bot_files::read_text(dir, file)?.map(String::into_bytes)),
        }
    }

    pub(super) fn save_uses(&self) -> R<()> {
        if let Some(dir) = &self.dir {
            let path = bot_files::inside(dir, "active.json")?;
            let text = serde_json::to_string(&self.uses).map_err(|e| Fail::other(e.to_string()))?;
            write_text(&path, &text, Some(0o600)).map_err(Fail::other)?;
        }
        Ok(())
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
                Self::read_file(dir, &file)?
                    .map(|data| serde_json::from_slice(&data))
                    .transpose()
                    .map_err(|e| Fail::other(format!("Invalid skill history: {e}")))?
                    .unwrap_or_default()
            }
        };
        // Upgrade old journals before returning a view or committing a staged
        // revision. A list or an already recorded view may never save again.
        if history.sanitize_reasons() {
            self.save(key, &history)?;
        }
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

    pub(super) fn staged(&self, key: &str, expected: &History) -> bool {
        let stored: Option<History> = match &self.dir {
            Some(dir) => Self::read_file(dir, &Self::file(key))
                .ok()
                .flatten()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok()),
            None => self.volatile.get(key).cloned(),
        };
        stored.is_some_and(|h| {
            h.version() == expected.version()
                && h.digest() == expected.digest()
                && h.pending
                    .as_ref()
                    .zip(expected.pending.as_ref())
                    .is_some_and(|(a, b)| a.version == b.version && a.digest == b.digest)
        })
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
    #[serde(default)]
    pub(super) curation: super::curation::Curation,
    #[serde(default)]
    pub(super) activity: Activity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    proof: Option<Proof>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    baseline: Option<Proof>,
    #[serde(default)]
    rollback_candidate: Option<u32>,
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
    #[serde(default)]
    exposures: Exposures,
    counts: Counts,
    #[serde(default)]
    verified: Counts,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    modified: Option<std::time::SystemTime>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    evidence: Option<EvidenceStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    basis: Option<EvidenceStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    report_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    restored: Option<u32>,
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

fn label(status: Option<EvidenceStatus>) -> &'static str {
    match status {
        Some(EvidenceStatus::Passed) => "passed",
        Some(EvidenceStatus::Failed) => "failed",
        Some(EvidenceStatus::Stale) => "stale",
        _ => "unverified",
    }
}

impl Revision {
    fn managed(&self) -> bool {
        matches!(
            self.action.as_str(),
            "create" | "install" | "patch" | "auto_rollback"
        )
    }
}

impl History {
    pub(super) fn changed_at(&self) -> Option<u64> {
        self.current.at_ms
    }

    pub(super) fn reviewable(&self) -> bool {
        self.generated()
            && !self.curation.pinned
            && self
                .previous
                .iter()
                .chain([&self.current])
                .all(|r| matches!(r.action.as_str(), "create" | "patch" | "auto_rollback"))
    }

    pub(super) fn modified(&self) -> Option<std::time::SystemTime> {
        self.current.modified
    }

    pub(super) fn stamp(&mut self, time: std::time::SystemTime) {
        self.current.modified = Some(time);
    }

    pub(super) fn owner_authored(&self) -> bool {
        self.current.action == "author"
    }

    pub(super) fn can_revert(&self, control: &super::AgentControl) -> bool {
        self.current.action == "patch"
            && self.previous.last().is_some_and(Revision::managed)
            && self
                .baseline
                .as_ref()
                .is_none_or(|proof| proof.status(control) == EvidenceStatus::Passed)
    }

    pub(super) fn protected(&self) -> bool {
        !self.current.managed()
    }

    pub(super) fn evidence(&mut self, status: EvidenceStatus, proof: Option<Proof>) {
        self.current.evidence = Some(status);
        if let Some(row) = &proof {
            self.current.report_digest = Some(row.report.clone());
        } else if status != EvidenceStatus::Stale {
            self.current.report_digest = None;
        }
        self.proof = proof;
        if matches!(status, EvidenceStatus::Stale | EvidenceStatus::Unknown) {
            self.rollback_candidate = None;
            self.streak = 0;
            self.activity.reset_failures();
        }
    }

    pub(super) fn fresh(&self, control: &super::AgentControl) -> bool {
        !matches!(
            self.current.evidence,
            Some(EvidenceStatus::Unknown | EvidenceStatus::Stale)
        ) && self
            .proof
            .as_ref()
            .is_none_or(|p| Some(p.status(control)) == self.current.evidence)
    }

    pub(super) fn refresh(&mut self, control: &super::AgentControl) -> bool {
        if self.proof.is_some()
            && !self.fresh(control)
            && !matches!(
                self.current.evidence,
                Some(EvidenceStatus::Unknown | EvidenceStatus::Stale)
            )
        {
            self.evidence(EvidenceStatus::Stale, None);
            return true;
        }
        false
    }

    pub(super) fn rollback(&self) -> Option<u32> {
        self.rollback_candidate
    }

    fn sanitize_reasons(&mut self) -> bool {
        let mut changed = false;
        for reason in self.last_failure.iter_mut().chain(
            self.previous
                .iter_mut()
                .chain([&mut self.current])
                .chain(&mut self.pending)
                .filter_map(|rev| rev.reason.as_mut()),
        ) {
            let safe = super::safe_reason(reason);
            if safe != *reason {
                *reason = safe;
                changed = true;
            }
        }
        changed
    }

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
        let mut row = json!({
            "name": name, "digest": self.digest(), "generated": self.generated(),
            "version": self.version(), "successes":self.total.successes,"failures":self.total.failures,
            "learned":self.generated() || self.previous.iter().chain([&self.current]).any(|r|r.action=="patch"),
            "enabled": enabled, "uses": self.total.uses(), "successRate": self.total.rate()
        });
        row["evidence"] = json!(label(self.current.evidence));
        if let Some(target) = self.rollback_candidate {
            row["rollbackCandidate"] = json!(target);
        }
        row["patches"] = Value::Array(self.patches(false));
        row
    }

    pub(super) fn preview(&self, body: &str) -> Value {
        let lines = body.lines().map(String::from).collect::<Vec<_>>();
        // Mask the whole file before the router separates metadata from the body.
        let masked = crate::redact::secret_lines(&lines).join("\n");
        let content = super::routing::Document::parse(&masked).body;
        json!({"content": content, "patches": self.patches(true)})
    }

    fn patches(&self, details: bool) -> Vec<Value> {
        self.previous
            .iter()
            .chain([&self.current])
            .rev()
            .filter(|rev| matches!(rev.action.as_str(), "patch" | "auto_rollback"))
            .map(|rev| {
                let mut row = json!({"version":rev.version, "evidence":label(rev.basis)});
                if rev.version > 1 {
                    row["fromVersion"] = json!(rev.version - 1);
                }
                if let Some(version) = rev.restored {
                    row["restoredVersion"] = json!(version);
                }
                if !details {
                    return row;
                }
                let reason = rev.reason.as_deref().map(|text| {
                    let lines = text.lines().map(String::from).collect::<Vec<_>>();
                    super::super::one_line(&crate::redact::secret_lines(&lines).join(" "), 240)
                });
                row["at"] = json!(rev.at_ms);
                row["reason"] = json!(reason);
                row
            })
            .collect()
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
            reason: reason.as_deref().map(super::safe_reason),
            exposures: Exposures::default(),
            basis: matches!(action, "patch" | "auto_rollback")
                .then_some(self.current.evidence)
                .flatten(),
            restored: if action == "auto_rollback" {
                self.rollback_candidate
            } else {
                None
            },
            ..Default::default()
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
        self.curation.stale_since = None;
        if let Some(at) = next.at_ms {
            self.curation.touch(at);
        }
        let old = std::mem::replace(&mut self.current, next);
        if old.version != 0 {
            self.previous.push(old);
            if self.previous.len() > 31 {
                self.previous.remove(0);
            }
        }
        self.streak = 0;
        self.activity = Activity::default();
        self.baseline = if self.current.action == "patch" {
            self.proof.take()
        } else {
            None
        };
        self.proof = None;
        self.rollback_candidate = None;
    }

    pub(super) fn expose(&mut self, session: &str, stage: Exposure) -> bool {
        // A selected excerpt counts for freshness even when it cannot
        // authorize outcome attribution (that still needs a view or binding).
        let touched = self.curation.touch(crate::clock::now_ms());
        self.activity
            .expose(session, stage, &mut self.current.exposures)
            || touched
    }

    pub(super) fn manual(&mut self, session: &str) -> bool {
        self.activity.manual(session)
    }

    pub(super) fn suggest_rollback(&mut self, version: u32) {
        self.rollback_candidate = Some(version);
    }

    pub(super) fn admit(&mut self, session: &str, evidence: &str) -> bool {
        self.activity.admit(session, evidence)
    }

    // Only two consecutive independent failures against a proven baseline
    // can revert a patch. A rollback is a fresh revision, never itself eligible.
    pub(super) fn rollback_target(&mut self, session: &str, passed: bool, now: u64) -> Option<u32> {
        self.current.verified.record(passed, 0);
        if self.current.action != "patch" || !self.activity.repeated_failure(session, passed) {
            return None;
        }
        let old = self.previous.last()?;
        let baseline = old.verified.rate()?;
        let cooling = self
            .previous
            .iter()
            .rev()
            .find(|r| r.action == "auto_rollback")
            .and_then(|r| r.at_ms)
            .is_some_and(|at| now.saturating_sub(at) < 86_400_000);
        (old.verified.successes >= 2
            && baseline >= 0.5
            && self.current.verified.rate()? <= baseline - 0.25
            && !cooling)
            .then_some(old.version)
    }

    pub(super) fn record(&mut self, success: bool, saved: u64, reason: Option<String>) {
        self.curation.touch(crate::clock::now_ms());
        self.total.record(success, saved);
        self.current.counts.record(success, saved);
        if success {
            self.rollback_candidate = None;
            self.streak = 0;
        } else {
            self.streak = self.streak.saturating_add(1);
            self.last_failure = reason.as_deref().map(super::safe_reason);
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
            "name":name, "scope":scope, "version":self.version(), "evidence":label(self.current.evidence),
            "uses":self.total.uses(), "success_rate":self.total.rate(),
            "successes":self.total.successes,"failures":self.total.failures,"tokens_saved":self.total.tokens_saved,
            "exposures":self.current.exposures,"consecutive_failures":self.streak,"trigger":trigger
        });
        if let Some(candidate) = self.rollback_candidate {
            result["rollback_candidate"] = json!(candidate);
        }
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
    fn legacy_history_keeps_counts_and_exposure_receipts_are_revision_scoped() {
        let counts = json!({"successes":2,"failures":0,"tokens_saved":8});
        let mut history: History = serde_json::from_value(json!({
            "current":{"version":1,"action":"create","digest":"old","counts":counts},
            "previous":[],"total":counts,"streak":0
        }))
        .unwrap();
        assert_eq!(history.success_rate(), Some(1.0));
        assert!(!history.admit("one", "check"));
        history.expose("one", Exposure::Viewed);
        assert!(history.admit("one", "check"));
        let mut history: History =
            serde_json::from_value(serde_json::to_value(history).unwrap()).unwrap();
        assert!(!history.admit("one", "check"));
        let revised = history.revision("new", "patch", Some(50), None).unwrap();
        history.commit(revised);
        assert!(!history.admit("one", "check"));
        history.expose("one", Exposure::Bound);
        assert!(history.admit("one", "check"));
    }

    #[test]
    fn unverified_baseline_does_not_authorize_a_rollback() {
        let mut h = History::default();
        h.commit(h.revision("v1", "create", Some(1), None).unwrap());
        h.record(true, 0, None);
        h.record(true, 0, None);
        h.commit(h.revision("v2", "patch", Some(2), None).unwrap());
        for id in ["one", "two", "three"] {
            h.record(false, 0, None);
            assert_eq!(h.rollback_target(id, false, 100), None);
        }
    }

    #[test]
    fn a_second_patch_is_protected_during_the_rollback_cooldown() {
        let mut h = History::default();
        h.commit(h.revision("v1", "auto_rollback", Some(1), None).unwrap());
        for _ in 0..2 {
            h.record(true, 0, None);
            h.rollback_target("stable", true, 1);
        }
        h.commit(h.revision("v2", "patch", Some(2), None).unwrap());
        for session in ["one", "two"] {
            h.record(false, 0, None);
            assert_eq!(h.rollback_target(session, false, 100), None);
        }
        h.record(false, 0, None);
        assert_eq!(h.rollback_target("third", false, 86_400_001), Some(1));
    }

    #[test]
    fn legacy_reasons_are_masked_before_view_and_rewrite() {
        let root = tempfile::tempdir().unwrap();
        let mut store = Store::new(Some(&root.path().join("items")));
        let mut history = store.load("key", "before", true).unwrap();
        history.commit(
            history
                .revision("current", "patch", Some(1), Some("cache".into()))
                .unwrap(),
        );
        history.stage(history.revision("future", "patch", Some(2), None).unwrap());
        let path = store.path("key").unwrap().unwrap();
        let mut raw = json!(history);
        raw["last_failure"] = json!("Authorization: Bearer example-secret");
        raw["previous"][0]["reason"] = json!("Example Person");
        raw["current"]["reason"] = json!("/Users/sample/private");
        raw["pending"]["reason"] = json!("key=example-secret");
        std::fs::write(&path, raw.to_string()).unwrap();
        let mut restored = store.load("key", "current", false).unwrap();
        let migrated = std::fs::read_to_string(&path).unwrap();
        assert!(!migrated.contains("example-secret") && !migrated.contains("Example Person"));
        let view = restored.describe("test", "project", Some("current"));
        assert_eq!(view["last_failure"], "[redacted]");
        assert!(
            view["history"]
                .as_array()
                .unwrap()
                .iter()
                .all(|r| r["reason"] == "[redacted]")
        );
        restored.record(true, 0, None);
        store.save("key", &restored).unwrap();
        for content in ["current", "future"] {
            std::fs::write(&path, raw.to_string()).unwrap();
            let history = store.load("key", content, false).unwrap();
            store.save("key", &history).unwrap();
            let saved = std::fs::read_to_string(&path).unwrap();
            for marker in [
                "Authorization",
                "example-secret",
                "Example Person",
                "/Users/",
            ] {
                assert!(!saved.contains(marker));
            }
        }
    }

    #[test]
    fn pending_revisions_and_failure_reasons_are_safe_at_the_storage_boundary() {
        let root = tempfile::tempdir().unwrap();
        let mut store = Store::new(Some(&root.path().join("items")));
        let mut history = store.load("key", "before", true).unwrap();
        history.record(
            false,
            0,
            Some("Authorization: Bearer example-secret".into()),
        );
        history.stage(
            history
                .revision("after", "rollback", Some(1), Some("Example Person".into()))
                .unwrap(),
        );
        store.save("key", &history).unwrap();
        let bytes = std::fs::read_to_string(store.path("key").unwrap().unwrap()).unwrap();
        assert!(!bytes.contains("example-secret") && !bytes.contains("Example Person"));
        assert_eq!(history.total.failures, 1);
    }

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
