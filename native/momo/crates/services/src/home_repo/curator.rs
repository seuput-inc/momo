//! Integration point for the on-demand curator. Implementations coordinate
//! leases and generate proposals. All writes, fencing and publishing stay here.
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

pub use super::firewall::private_report;
use super::{Error, Result, firewall};
use momo_base::{clock::wall_ms, sha256_hex};

mod admission;
pub use admission::Admission;
pub mod markdown;

/// Only apply to typed owner text. A topic like "customer" or a request
/// about one decision never changes the privacy of later turns. Restoring
/// saving requires a direct affirmative statement, not a quoted suggestion.
pub fn session_privacy_request(words: &str) -> Option<bool> {
    use regex::Regex;
    use std::sync::LazyLock;

    static CHAT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)(?:이|이번|현재)\s*(?:대화|채팅|세션)|\bthis\s+(?:chat|session|conversation)\b",
        )
        .expect("session scope")
    });
    static FUTURE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)앞으로|(?:지금|이제|다음)부터|\bfrom\s+now\s+on\b").expect("future turns")
    });
    static STOP: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?ix)
            비공개 | 기밀 | (?:저장|기억|기록|학습)\s*(?:하지\s*(?:마|말|않)|금지)
          | \b (?:private | confidential | off\s+the\s+record
              | (?:do\s+not|don['’]t|never)\s+(?:save|record|remember|store)) \b
        ",
        )
        .expect("session privacy request")
    });
    // A time qualifier alone does not turn an instruction about a repository,
    // log or file into a ban on learning. Remove only the matched instruction
    // so that a separate veto in the same sentence still wins.
    static DEVELOPMENT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?ix)
            (?:\bprivate\b|비공개)\s*(?:저장소|레포|리포지토리|repo(?:s|sitories|sitory)?\b)
          | (?:로그|파일|캐시|토큰|비밀번호)(?:는|은|을|를|도)?\s*(?:저장|기록)\s*(?:하지\s*(?:마|말|않)|금지)
          | \b(?:do\s+not|don['’]t|never)\s+(?:save|record|store)\s+
            (?:(?:the|any)\s+)?(?:logs?|files?|tokens?|passwords?)\b
        ",
        )
        .expect("development instructions")
    });
    static RESUME: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?ix)^
            (?: (?:이제(?:부터)?|앞으로|지금부터|다시|이\s*(?:대화|채팅|세션)(?:은|는|을|를)?)\s*)+
            (?:저장|기록|기억|학습)\s*해도\s*(?:돼요?|됩니다|좋아(?:요)?|괜찮아(?:요)?)[.!]*$
          | ^(?:from\s+now\s+on[,\s]+)?(?:you\s+(?:can|may)\s+save|(?:please\s+)?resume\s+saving)
            (?:\s+this\s+(?:chat|session|conversation))?(?:\s+again|\s+from\s+now\s+on)?[.!]*$
        ",
        )
        .expect("explicit permission to resume saving")
    });
    static RESTART: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)다시|\b(?:resume|again)\b").expect("resume saving"));
    // Scope and refusal can come in either order, with a destination or
    // other qualifiers in between. Never join unrelated sentences.
    if words
        .split(['.', '!', '?', '。', '！', '？', '\n'])
        .any(|sentence| {
            (CHAT.is_match(sentence) && STOP.is_match(sentence))
                || (FUTURE.is_match(sentence)
                    && STOP.is_match(&DEVELOPMENT.replace_all(sentence, " ")))
        })
    {
        Some(true)
    } else {
        (RESUME.is_match(words)
            && (CHAT.is_match(words) || FUTURE.is_match(words) || RESTART.is_match(words)))
        .then_some(false)
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Lesson,
    Decision,
    Playbook,
    Skill,
    Reference,
    Correction,
}

/// This sentence is readable evidence in an ordinary Markdown document.
/// Only a native attestation can establish its provenance.
pub const OBSERVATION_EVIDENCE: &str =
    "Reported in a completed session without an independent check.";

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum EvidenceKind {
    Check,
    Observation,
    Recovery,
    Skill,
}

/// The complete model input. No filesystem destination, shell command,
/// submitter identity or authorization decision comes from the model.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Proposal {
    pub kind: Kind,
    pub title: String,
    pub problem: String,
    pub resolution: String,
    #[serde(default)]
    pub applies_to: Vec<String>,
    pub evidence: Vec<String>,
    #[serde(default)]
    pub suggested_links: Vec<String>,
}

impl Proposal {
    pub fn observation(&self) -> bool {
        self.evidence == [OBSERVATION_EVIDENCE]
    }

    pub fn source_project(&self) -> Option<&str> {
        project_scope(&self.applies_to)
    }
}

/// A single canonical project scope is required even when a second
/// scope attempts to disguise its prefix with different capitalization.
pub fn project_scope(tags: &[String]) -> Option<&str> {
    let mut projects = tags.iter().filter(|tag| {
        tag.get(..8)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("project/"))
    });
    let project = projects.next()?.strip_prefix("project/")?;
    (!project.is_empty() && project.trim() == project && projects.next().is_none())
        .then_some(project)
}

pub fn valid_project_id(id: &str) -> bool {
    id.len() <= 220
        && id.split('/').all(|part| {
            !matches!(part, "" | "." | "..")
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
        })
}

/// Issued by the authorized native tool host. Kept only in the local inbox.
/// The proof is a reference to current evidence, never raw logs or credentials.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Submission {
    pub proposal: Proposal,
    pub source: String,
    pub proof: String,
}

impl Submission {
    /// Legacy or third-party native receipts can lack a recognizable proof.
    /// Keep their provenance absent instead of guessing from the title.
    pub fn evidence_kind(&self) -> Option<EvidenceKind> {
        let envelope: serde_json::Value = serde_json::from_str(&self.proof).ok()?;
        let proof = envelope["proof"].as_object()?;
        if proof.len() != 1 {
            return None;
        }
        match proof.keys().next()?.as_str() {
            "checks" | "report" => Some(EvidenceKind::Check),
            "observation" if self.proposal.observation() => Some(EvidenceKind::Observation),
            "recovery" if self.proposal.kind == Kind::Skill => Some(EvidenceKind::Skill),
            "recovery" => Some(EvidenceKind::Recovery),
            _ => None,
        }
    }

    pub(super) fn check(&self) -> Result<()> {
        let p = &self.proposal;
        if p.title.len() > 512 {
            return Err(Error::TooLarge);
        }
        if p.evidence.is_empty()
            || self.source.len() > 512
            // The local envelope may contain up to eight check IDs plus
            // the lane, visibility, worker and web grant pins. No raw logs.
            || self.proof.len() > 1024
            || [
                &p.title,
                &p.problem,
                &p.resolution,
                &self.source,
                &self.proof,
            ]
            .into_iter()
            .chain(&p.evidence)
            .chain(&p.applies_to)
            .any(|s| s.trim().is_empty())
        {
            return Err(Error::Forbidden);
        }
        for link in &p.suggested_links {
            firewall::validate_path(link)?;
            firewall::validate_learning(link)?;
        }
        firewall::validate_text(&self.source)?;
        firewall::validate_text(&self.proof)?;
        for text in [&p.title, &p.problem, &p.resolution]
            .into_iter()
            .chain(&p.evidence)
            .chain(&p.applies_to)
        {
            firewall::validate_learning(text)?;
        }
        let bytes = serde_json::to_vec(self).map_err(|_| Error::Forbidden)?;
        if bytes.len() > firewall::FILE_LIMIT {
            return Err(Error::TooLarge);
        }
        Ok(())
    }

    /// One receipt across retries and devices. Source session IDs must not defeat
    /// deduplication. Reordered tags, links or citations represent the same idea.
    pub fn key(&self) -> Result<String> {
        self.check()?;
        let mut normalized = self.proposal.clone();
        for list in [
            &mut normalized.suggested_links,
            &mut normalized.applies_to,
            &mut normalized.evidence,
        ] {
            list.sort();
            list.dedup();
        }
        Ok(sha256_hex(
            &serde_json::to_vec(&normalized).map_err(|_| Error::Forbidden)?,
        ))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Election {
    pub binding: String,
    pub device: String,
    pub head: String,
    pub keys: Vec<String>,
}

/// A grant from one shared electorate for this repository. The issuer must
/// retain one vote across restarts, fence expired owners and require overlapping
/// majorities when changing membership. Reachability alone is not membership.
/// No quorum during a partition means proposals remain durably queued.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Lease {
    pub binding: String,
    pub device: String,
    pub head: String,
    pub generation: u64,
    pub token: String,
    pub expires_at: u64,
    pub members: Vec<String>,
    pub votes: Vec<String>,
}

impl Lease {
    pub(super) fn covers(&self, election: &Election) -> bool {
        let members: BTreeSet<_> = self.members.iter().collect();
        let votes: BTreeSet<_> = self.votes.iter().collect();
        self.generation > 0
            && self.generation <= i64::MAX as u64
            && !self.token.trim().is_empty()
            && self.token.len() <= 512
            && !self.device.trim().is_empty()
            && self.members.iter().all(|id| !id.trim().is_empty())
            && self.binding == election.binding
            && self.device == election.device
            && self.head == election.head
            && self.expires_at > wall_ms()
            && members.len() == self.members.len()
            && votes.len() == self.votes.len()
            && votes.contains(&self.device)
            && votes.is_subset(&members)
            && votes.len() > members.len() / 2
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Claim,
    Commit,
    Publish,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocumentEdit {
    pub path: String,
    pub expected_blob: Option<String>,
    pub markdown: String,
}

/// Display metadata belongs to the local journal only. Never include an
/// account, session or lease identifier in a receipt or the Git tree.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "mode", rename_all = "lowercase", deny_unknown_fields)]
pub(super) enum Engine {
    Rules,
    Ai { model: String },
}

impl Engine {
    pub fn selected(model: Option<String>) -> Self {
        match model {
            Some(model)
                if !model.trim().is_empty()
                    && model.len() <= 256
                    && !model.chars().any(char::is_control)
                    && firewall::validate_text(&model).is_ok() =>
            {
                Self::Ai { model }
            }
            _ => Self::Rules,
        }
    }
}

/// A model can advise the native planner. Its proposed edits have exactly
/// the same preflight as the deterministic plan and no publication rights.
pub struct Assistance {
    pub model: String,
    pub edits: Vec<DocumentEdit>,
}

/// Screen generated prose before Markdown escaping can mask a credential.
pub fn check_prose(text: &str) -> Result<()> {
    firewall::validate_text(text)
}

pub const REFACTOR_LIMIT: usize = 5;

/// Only prose from eligible, revision-checked pairs reaches the tool-free
/// adviser. No destination, YAML, journal key or Git object id crosses over.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RefactorPair {
    pub source_title: String,
    pub source_excerpt: String,
    pub target_title: String,
    pub target_excerpt: String,
}

impl RefactorPair {
    pub(in crate::home_repo) const MAX_EXCERPT: usize = 1800;
    pub(in crate::home_repo) const MAX_TITLE: usize = 256;

    pub fn check(&self) -> Result<()> {
        for (value, limit) in [
            (&self.source_title, Self::MAX_TITLE),
            (&self.target_title, Self::MAX_TITLE),
            (&self.source_excerpt, Self::MAX_EXCERPT),
            (&self.target_excerpt, Self::MAX_EXCERPT),
        ] {
            if value.trim().is_empty() || value.len() > limit {
                return Err(Error::Forbidden);
            }
            check_prose(value)?;
        }
        Ok(())
    }
}

pub struct RefactorAdvice {
    pub model: String,
    pub merge: Vec<usize>,
}

impl RefactorAdvice {
    pub fn valid(&self, pairs: usize) -> bool {
        let mut seen = BTreeSet::new();
        self.merge.iter().all(|&id| id < pairs && seen.insert(id))
    }
}

/// A shared receipt may represent an in-flight push. Only Git ancestry can
/// distinguish an accepted push from an expired lease with no publication.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Candidate {
    pub binding: String,
    pub keys: Vec<String>,
    pub oid: String,
}

/// Private records of this binding in the existing WAL. Neither a network
/// request nor a tool argument can select an arbitrary journal key.
pub enum Record<'a> {
    Ballot,
    Jit,
    Signals(&'a str),
}

impl Record<'_> {
    pub(super) fn key(&self) -> String {
        match self {
            Self::Ballot => "curator.ballot".into(),
            Self::Jit => "curator.jit".into(),
            Self::Signals(project) => format!(
                "curator.signals.{}",
                momo_base::sha256_hex(project.as_bytes())
            ),
        }
    }
}

/// This binding's delivered references over the last 24 hours. Minute
/// buckets keep the journal bounded without retaining prompts or revisions.
#[derive(Default, Serialize, Deserialize)]
pub struct JitHits(BTreeMap<u64, u64>);

impl JitHits {
    fn window(now_ms: u64) -> std::ops::RangeInclusive<u64> {
        let minute = now_ms / 60_000;
        minute.saturating_sub(24 * 60 - 1)..=minute
    }

    pub fn record(&mut self, now_ms: u64, count: usize) {
        let window = Self::window(now_ms);
        self.0.retain(|minute, _| window.contains(minute));
        let hits = self.0.entry(*window.end()).or_default();
        *hits = hits.saturating_add(count as u64);
    }

    pub(super) fn recent(&self, now_ms: u64) -> u64 {
        self.0
            .range(Self::window(now_ms))
            .fold(0, |sum, (_, n)| sum.saturating_add(*n))
    }
}

/// Only a display name may leave the election, never the peer id or term.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ActiveDevice {
    Local,
    #[serde(untagged)]
    Peer {
        name: String,
    },
}

/// Methods run on a blocking worker, never on the IPC or network event loop.
/// A leader is eligible only while synchronized to the given head. The shared
/// authority rechecks current device grants, term, quorum and durable receipts
/// on every fence. A repeated key already published must never receive a lease.
/// A result is acknowledged only after the Git ancestry check has succeeded.
pub trait CuratorPort: Send + Sync {
    /// Local observation only. No active majority lease means no device.
    fn active_device(&self, _binding: &str) -> Option<ActiveDevice> {
        None
    }
    /// Return all known and ambiguous candidates for these keys, including
    /// a previous leader that lost its push response. Fail closed if offline.
    fn candidates(&self, election: &Election) -> Result<Vec<Candidate>>;
    fn acquire(&self, election: &Election) -> Result<Lease>;
    /// Durably associate keys and OID in the same quorum before pushing.
    /// Reject stale terms and overlapping keys. The association outlives a
    /// release until reconciled against the observed remote branch.
    fn reserve(&self, lease: &Lease, election: &Election, oid: &str) -> Result<()>;
    fn current(&self, lease: &Lease, election: &Election, phase: Phase) -> bool;
    fn evidence_valid(&self, submission: &Submission) -> bool;
    /// A privacy withdrawal must discard the proposal text as well as
    /// stopping publication. This is distinct from a stale test receipt.
    /// An unreadable flag defers the decision. Never discard the text on a read error.
    fn private_submission(&self, _submission: &Submission) -> Result<bool> {
        Ok(false)
    }
    fn eligible(&self, submission: &Submission) -> Result<bool> {
        Ok(!self.private_submission(submission)? && self.evidence_valid(submission))
    }
    /// Return a local revision only if the active page still contains the
    /// verified solution in exactly the submitted scope. Never run inference.
    fn verified_target(&self, _binding: &str, _proposal: &Proposal) -> Option<(String, String)> {
        None
    }
    /// Local selection only. Empty or unavailable means no inference.
    fn model(&self) -> Option<String> {
        None
    }
    /// Bounded, optional, and called at most once per sync, outside both
    /// binding locks. Distinguish an unavailable advisor from a rejected answer.
    fn assist(&self, _lease: &Lease, _proposals: &[Submission]) -> Result<Assistance> {
        Err(Error::Offline)
    }
    /// Recent keyboard or mouse input, a busy local session or an
    /// unavailable observation must not start a background pass.
    fn idle_ms(&self) -> u64 {
        0
    }
    fn advise_refactor(&self, _lease: &Lease, _pairs: &[RefactorPair]) -> Result<RefactorAdvice> {
        Err(Error::Offline)
    }
    /// Always deterministic, including when isolating a refused proposal.
    fn prepare(&self, lease: &Lease, proposals: &[Submission]) -> Result<Vec<DocumentEdit>>;
    fn release(&self, lease: &Lease);
    fn published(&self, binding: &str, keys: &[String], oid: &str) -> Result<()>;
}

pub struct Unregistered;

impl CuratorPort for Unregistered {
    fn candidates(&self, _: &Election) -> Result<Vec<Candidate>> {
        Err(Error::CuratorBusy)
    }
    fn acquire(&self, _: &Election) -> Result<Lease> {
        Err(Error::CuratorBusy)
    }
    fn reserve(&self, _: &Lease, _: &Election, _: &str) -> Result<()> {
        Err(Error::CuratorBusy)
    }
    fn current(&self, _: &Lease, _: &Election, _: Phase) -> bool {
        false
    }
    fn evidence_valid(&self, _: &Submission) -> bool {
        false
    }
    fn prepare(&self, _: &Lease, _: &[Submission]) -> Result<Vec<DocumentEdit>> {
        Err(Error::CuratorBusy)
    }
    fn release(&self, _: &Lease) {}
    fn published(&self, _: &str, _: &[String], _: &str) -> Result<()> {
        Err(Error::CuratorBusy)
    }
}

pub(super) struct Claim<'a> {
    pub port: &'a dyn CuratorPort,
    pub lease: Lease,
    pub election: Election,
    pub proposals: Vec<Submission>,
    /// Evidence can be revoked at any fence. Preserve the exact failed row
    /// through cleanup without conflating it with a repository access error.
    pub invalid_evidence: std::cell::Cell<Option<(usize, bool)>>,
}

impl Claim<'_> {
    /// Refactoring is elected for an existing clean revision. Its one
    /// election key never enters the proposal queue as a fake submission.
    pub fn proposal_keys(&self) -> &[String] {
        if self.proposals.is_empty() {
            &[]
        } else {
            &self.election.keys
        }
    }

    pub fn check(&self, phase: Phase) -> Result<()> {
        if !self.lease.covers(&self.election)
            || !self.port.current(&self.lease, &self.election, phase)
        {
            return Err(Error::CuratorBusy);
        }
        for (index, proposal) in self.proposals.iter().enumerate() {
            proposal.check()?;
            let private = self.port.private_submission(proposal)?;
            if private || !self.port.evidence_valid(proposal) {
                self.invalid_evidence.set(Some((index, private)));
                return Err(Error::Forbidden);
            }
        }
        Ok(())
    }
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        self.port.release(&self.lease);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_learning_privacy_detects_session_scope_across_intervening_words() {
        let missed = [
            "이 대화는 홈 레포에 저장하지 마",
            "이 대화는 GitHub에 저장하지 마",
            "이 대화는 전부 저장하지 마",
            "앞으로 이 대화 로그는 저장하지 마",
            "이 대화에서 나온 내용은 저장하지 마",
            "앞으로 나오는 내용은 저장하지 마",
            "Do not save any of this chat",
            "앞으로 로그는 저장하지 마, 이 대화도 학습하지 마",
            "지금부터 private 저장소로 바꾸고 이 대화는 비공개로 해",
            "From now on do not save logs or remember this chat, keep it private",
        ]
        .into_iter()
        .filter(|words| session_privacy_request(words) != Some(true))
        .collect::<Vec<_>>();
        assert!(missed.is_empty(), "{missed:?}");
        for words in [
            "지금부터 private 저장소로 바꿔",
            "앞으로 로그는 저장하지 마",
            "이제부터 비공개 레포를 사용해",
            "From now on, do not save logs.",
            "Use a private repository from now on.",
            "이 대화에서 고객 요청을 확인해 줘.",
            "이 대화를 요약해. 이 결정은 저장하지 마.",
            "Do not save this. Summarize this chat.",
        ] {
            assert_eq!(session_privacy_request(words), None, "{words}");
        }
    }

    #[test]
    fn home_learning_privacy_requires_scope_or_resumption_to_lift_a_ban() {
        for words in ["저장해도 돼", "기억해도 돼", "You can save"] {
            assert_eq!(session_privacy_request(words), None, "{words}");
        }
        for words in [
            "이 대화는 저장해도 돼",
            "이제 다시 기억해도 돼",
            "앞으로 저장해도 돼",
            "You can save this conversation.",
            "You can save again.",
            "Please resume saving.",
        ] {
            assert_eq!(session_privacy_request(words), Some(false), "{words}");
        }
    }

    #[test]
    fn jit_counts_expire_without_a_new_delivery_and_stay_bounded() {
        let mut hits = JitHits::default();
        let day = 24 * 60 * 60_000;
        hits.record(day, 1);
        hits.record(day + 1, 3);
        hits.record(day + 60_000, 2);
        assert_eq!(hits.recent(day * 2 - 1), 6);
        assert_eq!(hits.recent(day * 2), 2);
        assert_eq!(hits.recent(day * 3), 0);
        hits.record(day * 3, 1);
        assert_eq!(hits.0.len(), 1);
        assert_eq!(hits.recent(day * 3), 1);
    }
}
