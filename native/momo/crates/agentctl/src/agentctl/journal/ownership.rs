//! Cross-host moves keep bot IDs. The authenticated peer is local to each
//! side. Only the coordinator can publish or restore after checking the
//! opposite host's durable decision. A staged record never grants execution.
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::Path;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::bots::GroupModel;
use crate::agent::BackendId;

pub const VERSION: u8 = 2;

// Only typed transfer diagnostics may reach the preview. Storage and provider
// errors can quote message content, paths, tokens or malformed JSON.
#[derive(Debug)]
pub(crate) struct HistoryIssue(String);

impl std::fmt::Display for HistoryIssue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for HistoryIssue {}

impl HistoryIssue {
    pub(crate) fn error(kind: io::ErrorKind, message: impl Into<String>) -> io::Error {
        io::Error::new(kind, Self(message.into()))
    }

    pub(crate) fn reason(error: &io::Error) -> String {
        if let Some(issue) = error.get_ref().and_then(|e| e.downcast_ref::<Self>()) {
            return issue.to_string();
        }
        match error.kind() {
            io::ErrorKind::InvalidData => "inconsistent or unreadable history records".into(),
            io::ErrorKind::WouldBlock => "worker termination is not confirmed".into(),
            kind => kind.to_string(),
        }
    }
}

/// Allow-list instead of copying BotRecord (contains local handles, worker
/// routes, creation receipts and folder identities). Project paths are labels,
/// never authority to open a path supplied by a peer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Registration {
    pub name: String,
    pub paused: bool,
    pub avatar_color: Option<String>,
    pub avatar_shape: Option<String>,
    pub backend: BackendId,
    pub model: Option<String>,
    pub group_model: Option<GroupModel>,
    pub stale_days: Option<f64>,
    pub auto_approve: bool,
    pub chat_approval: Option<String>,
    pub reach: BTreeSet<String>,
    pub all_paired: bool,
    pub host_mcp: Option<BTreeSet<String>>,
    pub project: Option<String>,
    pub skill_projects: BTreeSet<String>,
    pub files: BTreeMap<String, String>,
    pub schedules: Vec<ScheduleNotice>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScheduleNotice {
    pub id: String,
    pub next_ms: Option<i64>,
}

/// Embedded in the sealed room snapshot, never sent to the renderer. The
/// respective stores own strict decoding and validation of their wire values.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Bundle {
    pub version: u8,
    pub bots: BTreeMap<String, Registration>,
    pub boards: Value,
    pub chats: Value,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Claim {
    pub operation: String,
    pub peer: String,
    pub room: String,
    pub digest: String,
    pub bots: BTreeSet<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Phase {
    Reserved,
    Active,
    Cancelled,
    Sealed,
    Restored,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub claim: Claim,
    pub phase: Phase,
    /// Active opens the installed histories before bots.json is committed.
    /// Restored now follows both source writes. Older entries lack this
    /// field and cannot prove whether a missing registration was deleted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registered: Option<bool>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Ledger(BTreeMap<String, Entry>);

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Invalid or conflicting bot ownership decision",
    )
}

fn valid(claim: &Claim) -> bool {
    let hash = |s: &str| {
        s.len() == 64
            && s.bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    };
    hash(&claim.operation)
        && hash(&claim.digest)
        && !claim.bots.is_empty()
        && [&claim.peer, &claim.room]
            .into_iter()
            .chain(&claim.bots)
            .all(|id| !id.trim().is_empty() && !id.chars().any(char::is_control))
}

// The profile has one writer service. Serialize inbound and outbound claims
// across their independent locks and reread after any ambiguous sync error.
static WRITER: Mutex<()> = Mutex::new(());

impl Ledger {
    fn read(path: &Path) -> io::Result<Self> {
        match path.symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Ok(m) if m.is_file() && !crate::fs::disk::linked(&m) => {}
            _ => return Err(invalid()),
        }
        let ledger: Self = serde_json::from_slice(&std::fs::read(path)?)?;
        if ledger
            .0
            .iter()
            .any(|(id, e)| id != &e.claim.operation || !valid(&e.claim))
        {
            return Err(invalid());
        }
        Ok(ledger)
    }

    pub fn load(profile: &Path) -> io::Result<Self> {
        Self::read(&profile.join("bot-ownership.json"))
    }

    pub fn get(&self, operation: &str) -> Option<&Entry> {
        self.0.get(operation)
    }

    pub(crate) fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.0.values()
    }

    pub fn blocked(&self, bot: &str) -> bool {
        self.0.values().any(|e| {
            matches!(e.phase, Phase::Reserved | Phase::Sealed) && e.claim.bots.contains(bot)
        })
    }

    pub fn registration_pending(&self, bot: &str) -> bool {
        self.entries().any(|e| {
            e.phase == Phase::Active && e.registered == Some(false) && e.claim.bots.contains(bot)
        })
    }

    pub fn decide(profile: &Path, claim: &Claim, phase: Phase) -> io::Result<()> {
        Self::record(profile, claim, phase, false)
    }

    pub fn registered(profile: &Path, claim: &Claim) -> io::Result<()> {
        Self::record(profile, claim, Phase::Active, true)
    }

    fn record(profile: &Path, claim: &Claim, phase: Phase, registered: bool) -> io::Result<()> {
        use Phase::*;
        let _guard = WRITER.lock().map_err(|_| invalid())?;
        let mut ledger = Self::load(profile)?;
        if !valid(claim) {
            return Err(invalid());
        }
        let previous = ledger.get(&claim.operation);
        if registered && previous.is_none_or(|e| e.phase != Active) {
            return Err(invalid());
        }
        let registered = match phase {
            Active => Some(registered || previous.is_some_and(|e| e.registered == Some(true))),
            Restored => Some(true),
            _ => None,
        };
        match previous {
            Some(old)
                if old.claim == *claim
                    && (old.phase == phase
                        || matches!(
                            (old.phase, phase),
                            (Reserved, Active | Cancelled) | (Sealed, Restored)
                        )) => {}
            None if matches!(phase, Reserved | Sealed)
                && !ledger.0.values().any(|e| {
                    !matches!(e.phase, Cancelled | Restored)
                        && (e.claim.room == claim.room || !e.claim.bots.is_disjoint(&claim.bots))
                }) => {}
            _ => return Err(invalid()),
        }
        ledger.0.insert(
            claim.operation.clone(),
            Entry {
                claim: claim.clone(),
                phase,
                registered,
            },
        );
        // Repeat the durable write even on retry: rename may have succeeded
        // without its directory flush. Never defer ownership changes.
        crate::disk::tree::write_durable_bytes(
            &profile.join("bot-ownership.json"),
            &serde_json::to_vec(&ledger)?,
            Some(0o600),
            0o700,
        )
        .map_err(|e| io::Error::other(e.message))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Phase::*;

    fn claim() -> Claim {
        Claim {
            operation: "a".repeat(64),
            peer: "paired".into(),
            room: "group".into(),
            digest: "b".repeat(64),
            bots: ["one".into(), "two".into()].into(),
        }
    }

    #[test]
    fn reservation_and_seal_survive_reopen_and_reject_late_decisions() {
        for (first, last, late) in [
            (Reserved, Active, Cancelled),
            (Reserved, Cancelled, Active),
            (Sealed, Restored, Active),
        ] {
            let root = tempfile::tempdir().unwrap();
            let p = root.path();
            let c = claim();
            assert!(Ledger::decide(p, &c, last).is_err());
            Ledger::decide(p, &c, first).unwrap();
            let pending = Ledger::load(p).unwrap();
            assert!(pending.blocked("two"));
            assert!(!pending.blocked("resident"));
            let mut other = c.clone();
            other.operation = "c".repeat(64);
            assert!(Ledger::decide(p, &other, first).is_err());
            other = c.clone();
            other.peer = "another".into();
            assert!(Ledger::decide(p, &other, last).is_err());
            for _ in 0..2 {
                Ledger::decide(p, &c, last).unwrap();
            }
            assert!(Ledger::decide(p, &c, late).is_err());
            assert!(Ledger::decide(p, &c, first).is_err());
            assert_eq!(
                Ledger::load(p).unwrap().get(&c.operation).unwrap().phase,
                last
            );
        }
    }
}
