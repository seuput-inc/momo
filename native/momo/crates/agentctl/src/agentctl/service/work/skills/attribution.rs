//! Keep identifiers and receipts private. A routed excerpt is never evidence
//! of use. Only an explicit read or a worker binding enters the live index.
use super::*;
use crate::agent::BackendId;
use crate::agentctl::journal::attachments::sha256_hex;
use crate::agentctl::journal::items::EvidenceStatus;
use serde::Serialize;
use std::collections::VecDeque;

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Exposure {
    Routed,
    Viewed,
    Bound,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Exposures {
    routed: u64,
    viewed: u64,
    bound: u64,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Session {
    id: String,
    stages: Vec<Exposure>,
    manual: bool,
    #[serde(default)]
    automatic: bool,
    #[serde(default)]
    cursor: ledger::Cursor,
}

// Reset on revision change. Persist only hashes and never report prose,
// commands or session paths. Limit the journal independently of live tabs.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Activity {
    sessions: VecDeque<Session>,
    receipts: VecDeque<String>,
    last_failed: Option<String>,
}

impl Activity {
    fn session(&mut self, id: &str) -> &mut Session {
        if let Some(i) = self.sessions.iter().position(|s| s.id == id) {
            return &mut self.sessions[i];
        }
        if self.sessions.len() >= 128 {
            self.sessions.pop_front();
        }
        self.sessions.push_back(Session {
            id: id.into(),
            ..Default::default()
        });
        self.sessions.back_mut().unwrap()
    }

    pub(super) fn expose(&mut self, id: &str, stage: Exposure, totals: &mut Exposures) -> bool {
        let session = self.session(id);
        if session.stages.contains(&stage) {
            return false;
        }
        session.stages.push(stage);
        let count = match stage {
            Exposure::Routed => &mut totals.routed,
            Exposure::Viewed => &mut totals.viewed,
            Exposure::Bound => &mut totals.bound,
        };
        *count = count.saturating_add(1);
        true
    }

    pub(super) fn manual(&mut self, session: &str) -> bool {
        let used = self.session(session);
        if used.automatic {
            return false;
        }
        used.manual = true;
        self.last_failed = None;
        true
    }

    pub(super) fn admit(&mut self, session: &str, evidence: &str) -> bool {
        if !self.sessions.iter().any(|s| {
            s.id == session
                && !s.manual
                && s.stages
                    .iter()
                    .any(|stage| matches!(stage, Exposure::Viewed | Exposure::Bound))
        }) {
            return false;
        }
        let key = sha256_hex(format!("{session}:{evidence}").as_bytes());
        if self.receipts.contains(&key) {
            return false;
        }
        if self.receipts.len() >= 256 {
            self.receipts.pop_front();
        }
        self.receipts.push_back(key);
        self.session(session).automatic = true;
        true
    }

    pub(super) fn reset_failures(&mut self) {
        self.last_failed = None;
    }

    pub(super) fn repeated_failure(&mut self, session: &str, passed: bool) -> bool {
        let previous = self.last_failed.take();
        if passed {
            return false;
        }
        self.last_failed = Some(session.into());
        previous.is_some_and(|id| id != session)
    }
}

pub(super) struct SessionId {
    hash: String,
    backend: BackendId,
    cursor: ledger::Cursor,
}

// The original receipt id stays stable when a provisional handle is confirmed.
// Only hashes and the local skill name survive a restart, never a path, prompt
// or provider handle. Even a forged index cannot name a file to write.
#[derive(Clone, Serialize, Deserialize, PartialEq)]
struct Used {
    session: String,
    backend: BackendId,
    receipt: String,
    key: String,
    name: String,
    version: u32,
    digest: String,
}

// Leave room under FILE_MAX even with 64-byte names and provider labels.
const MAX_USES: usize = 384;

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Uses(VecDeque<Used>);

impl Uses {
    pub(super) fn restore(bytes: &[u8]) -> Option<Self> {
        let mut uses = serde_json::from_slice::<Self>(bytes).ok()?;
        uses.0.retain(|entry| {
            valid_name(&entry.name)
                && [&entry.session, &entry.receipt, &entry.key, &entry.digest]
                    .iter()
                    .all(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        });
        uses.0.drain(..uses.0.len().saturating_sub(MAX_USES));
        Some(uses)
    }

    pub(super) fn receipt_id<'a>(
        &'a self,
        session: &'a SessionId,
        key: &str,
        version: u32,
    ) -> &'a str {
        let key = sha256_hex(key.as_bytes());
        self.0
            .iter()
            .find(|u| u.session == session.hash && u.key == key && u.version == version)
            .map_or(&session.hash, |u| &u.receipt)
    }

    // Once this session has used a named skill it may not silently carry
    // a patch over to a same-named skill, even a recreation with v1 bytes.
    pub(super) fn matches_use(
        &self,
        session: &SessionId,
        key: &str,
        name: &str,
        history: &History,
    ) -> bool {
        let key = sha256_hex(key.as_bytes());
        let mut found = false;
        for used in self
            .0
            .iter()
            .filter(|u| u.session == session.hash && u.name == name)
        {
            found = true;
            if used.key == key
                && used.version == history.version()
                && used.digest == history.digest()
                && history
                    .activity
                    .sessions
                    .iter()
                    .any(|seen| seen.id == used.receipt)
            {
                return true;
            }
        }
        !found
    }

    fn remember(&mut self, used: Used) -> bool {
        if self.0.contains(&used) {
            return false;
        }
        self.0
            .retain(|u| u.session != used.session || u.key != used.key);
        if self.0.len() >= MAX_USES {
            self.0.pop_front();
        }
        self.0.push_back(used);
        true
    }
}

impl Store {
    pub(super) fn expose(
        &mut self,
        session: &SessionId,
        stage: Exposure,
        target: &hub::Target,
        name: &str,
        history: &mut History,
    ) -> R<()> {
        let key = target.key(name);
        let receipt = self
            .uses
            .receipt_id(session, &key, history.version())
            .to_owned();
        let first_use = !history
            .activity
            .session(&receipt)
            .stages
            .iter()
            .any(|s| *s != Exposure::Routed);
        if history.expose(&receipt, stage) {
            if stage != Exposure::Routed && first_use {
                history.activity.session(&receipt).cursor = session.cursor.clone();
            }
            self.save(&key, history)?;
        }
        if stage != Exposure::Routed
            && self.uses.remember(Used {
                session: session.hash.clone(),
                backend: session.backend,
                receipt,
                key: sha256_hex(key.as_bytes()),
                name: name.into(),
                version: history.version(),
                digest: history.digest().into(),
            })
        {
            self.save_uses()?;
        }
        Ok(())
    }

    fn attribute(
        &mut self,
        control: &AgentControl,
        tab: &ControlTab,
        target: &hub::Target,
        used: &Used,
        event: Option<(&str, bool)>,
    ) -> R<()> {
        let rel = target.scope.file(&used.name);
        let Some(content) = bot_files::read_text(&target.folder, &rel)? else {
            return Ok(());
        };
        let key = &target.key(&used.name);
        let now = control.now() as u64;
        let mut history = self.load(key, &content, false)?;
        if history.version() != used.version || history.digest() != used.digest {
            return Ok(());
        }
        let Some(session) = history
            .activity
            .sessions
            .iter_mut()
            .find(|s| s.id == used.receipt && !s.manual)
        else {
            return Ok(());
        };
        let live = event.and_then(|(id, _)| {
            id.strip_prefix("report:")
                .or_else(|| id.strip_prefix("review:"))
        });
        let before = session.cursor.clone();
        let (linked, proofs) = session.cursor.pending(control, tab, live);
        let mut changed = before != session.cursor;
        let mut outcomes = Vec::new();
        for proof in proofs {
            let status = proof.status(control);
            outcomes.push((proof.report.clone(), status, Some(proof)));
        }
        // Ordinary session checks have no item. Never fall back to the mail
        // boolean for a linked worker, including a refused or stale report.
        if let Some((id, passed)) = event
            && (!linked || live.is_none())
        {
            let status = if passed {
                EvidenceStatus::Passed
            } else {
                EvidenceStatus::Failed
            };
            outcomes.push((id.to_owned(), status, None));
        }
        changed |= history.refresh(control);
        for (id, status, proof) in outcomes {
            if !history.admit(&used.receipt, &id) {
                continue;
            }
            changed = true;
            let checked = proof.is_some() || id.starts_with("report:");
            if checked {
                history.evidence(status, proof);
            }
            let passed = match status {
                EvidenceStatus::Passed => true,
                EvidenceStatus::Failed => false,
                _ => continue,
            };
            history.record(passed, 0, (!passed).then(|| "Verification failed".into()));
            if checked
                && let Some(version) = history.rollback_target(&used.receipt, passed, now)
                && history.can_revert(control)
            {
                history.suggest_rollback(version);
            }
        }
        if !changed {
            return Ok(());
        }
        self.save(key, &history)?;
        if let Some(version) = history.rollback() {
            let previous = self.restore(key, &history, version)?;
            hub::review_owned(scan::scan(&previous).risk)?;
            if !control.host.state().full_enabled
                || history.modified().is_none()
                || routing::Document::parse(&content).manual
            {
                return Ok(());
            }
            let guard = || {
                control.current_skill_session(tab)
                    && control.host.state().full_enabled
                    && session_hash(control, tab) == used.session
                    && control
                        .review_targets(tab)
                        .iter()
                        .any(|t| t.key(&used.name) == *key && t.folder == target.folder)
            };
            self.replace_checked(
                &Change {
                    key,
                    folder: &target.folder,
                    rel: &rel,
                    old: Some(&content),
                    action: "auto_rollback",
                    now,
                    reason: Some(format!("Verification regressed. Restored v{version}.")),
                },
                &mut history,
                &previous,
                Some((control, &guard)),
            )?;
        }
        Ok(())
    }
}

fn session_hash(control: &AgentControl, tab: &ControlTab) -> String {
    sha256_hex(routing::session_key(control, tab).as_bytes())
}

pub(super) fn session_id(control: &AgentControl, tab: &ControlTab) -> SessionId {
    SessionId {
        hash: session_hash(control, tab),
        backend: tab.backend.unwrap_or(BackendId::Omp),
        cursor: ledger::Cursor::start(control, tab),
    }
}

impl SessionId {
    pub(super) fn current(&self, control: &AgentControl, tab: &ControlTab) -> bool {
        self.hash == session_hash(control, tab)
    }
}

impl AgentControl {
    pub(in crate::agentctl::service) fn promote_skill_session(&self, old: &str, new: &str) {
        if !crate::agent::journal::is_pending_native_id(old) {
            return;
        }
        let mut store = self.skills.relock();
        store.promote_reviews(old, new);
        let mut changed = false;
        for used in &mut store.uses.0 {
            let hash = |id: &str| sha256_hex(format!("{}:{id}", used.backend).as_bytes());
            if used.session == hash(old) {
                used.session = hash(new);
                changed = true;
            }
        }
        if changed && store.save_uses().is_err() {
            eprintln!("[skills] could not persist session promotion");
        }
    }

    pub(in crate::agentctl::service) async fn skill_evidence(
        &self,
        tab: &ControlTab,
        evidence: String,
        passed: bool,
    ) {
        if !super::super::capabilities::current(&self.host.state(), tab) || self.worker_revoked(tab)
        {
            return;
        }
        let tab = tab.clone();
        let control = self.clone();
        let report = evidence.strip_prefix("report:").map(str::to_owned);
        let owner = tab.clone();
        let _ = tokio::task::spawn_blocking(move || {
            let _lifecycle = control.bot_moves.blocking_read();
            control.review_skills(&tab, Some((&evidence, passed)));
        })
        .await;
        if let Some(report) = report {
            self.home_report(&owner, report).await;
        }
    }

    fn review_targets(&self, tab: &ControlTab) -> Vec<std::sync::Arc<hub::Target>> {
        let state = self.host.state();
        let mut targets = self.skill_targets(tab, None);
        if let Some(parent) = state.parent_of(&tab.tab_id)
            && let Some(opener) = state.tabs.iter().find(|t| t.tab_id == parent)
            && self.current_skill_session(opener)
        {
            targets.extend(self.skill_targets(opener, Some(tab)));
        }
        // A bot can consult other projects, but a report can only mutate
        // the current checkout's project skill.
        targets.retain(|target| {
            target.scope != Scope::Project || target.folder == Path::new(&tab.cwd)
        });
        targets
    }

    pub(super) fn review_skills(&self, tab: &ControlTab, event: Option<(&str, bool)>) {
        if !self.current_skill_session(tab) {
            return;
        }
        let session = session_hash(self, tab);
        let mut store = self.skills.relock();
        let uses: Vec<_> = store
            .uses
            .0
            .iter()
            .filter(|u| u.session == session)
            .cloned()
            .collect();
        if uses.is_empty() {
            return;
        }
        let targets = self.review_targets(tab);
        for used in uses {
            let Some(target) = targets
                .iter()
                .find(|target| sha256_hex(target.key(&used.name).as_bytes()) == used.key)
            else {
                continue;
            };
            if store.attribute(self, tab, target, &used, event).is_err() {
                eprintln!("[skills] could not record evidence or recover revision");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restored_uses_remain_bounded_and_reject_untrusted_names() {
        let mut uses = Uses::default();
        let entry = |i: usize| Used {
            session: sha256_hex(i.to_string().as_bytes()),
            backend: BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity),
            receipt: "a".repeat(64),
            key: "b".repeat(64),
            name: "c".repeat(64),
            version: u32::MAX,
            digest: "d".repeat(64),
        };
        for i in 0..=MAX_USES {
            uses.remember(entry(i));
        }
        assert_eq!(uses.0.len(), MAX_USES);
        assert_eq!(uses.0[0].session, entry(1).session);
        assert!(serde_json::to_vec(&uses).unwrap().len() < bot_files::FILE_MAX);
        uses.0.push_back(entry(MAX_USES + 1));
        let mut invalid = entry(MAX_USES + 2);
        invalid.name = "../escape".into();
        uses.0.push_back(invalid);
        let restored = Uses::restore(&serde_json::to_vec(&uses).unwrap()).unwrap();
        assert_eq!(restored.0.len(), MAX_USES);
        assert_eq!(restored.0[0].session, entry(2).session);
        assert_eq!(
            restored.0.back().unwrap().session,
            entry(MAX_USES + 1).session
        );
    }

    #[test]
    fn only_recent_sessions_and_receipts_remain_eligible() {
        let mut activity = Activity::default();
        let mut counts = Exposures::default();
        for i in 0..1000 {
            let id = i.to_string();
            activity.expose(&id, Exposure::Viewed, &mut counts);
            assert!(activity.admit(&id, "pass"));
        }
        assert_eq!(activity.sessions.len(), 128);
        assert_eq!(activity.receipts.len(), 256);
        assert!(!activity.admit("0", "other"));
        assert!(!activity.admit("999", "pass"));
        assert!(activity.admit("999", "other"));
    }
}
