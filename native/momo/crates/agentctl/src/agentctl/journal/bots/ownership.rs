//! Only the authenticated room coordinator supplies claims. Source records
//! stay local (including handles and folder identities). Do not run ordinary
//! deletion, folder cleanup, kickoff, or worker delivery for a move.
use super::{BotRecord, Bots, same_bot_cwd};
use crate::agentctl::journal::ownership::{Claim, Ledger, Phase};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::PathBuf;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LocalCopy {
    claim: Claim,
    records: Vec<BotRecord>,
    checksum: String,
}

fn checksum(claim: &Claim, records: &[BotRecord]) -> Result<String, String> {
    Ok(momo_base::sha256_hex(
        &serde_json::to_vec(&(claim, records)).map_err(|_| conflict())?,
    ))
}

fn conflict() -> String {
    "The bot registry changed or a bot identity is already in use.".into()
}

fn name(value: &str) -> String {
    crate::paths::nfc(value.trim()).to_lowercase()
}

impl Bots {
    pub(super) fn ownership_blocked(&self, id: &str) -> bool {
        self.profile()
            .is_some_and(|p| Ledger::load(p).map_or(true, |l| l.blocked(id)))
    }

    // A seal can reach disk before bots.json is replaced. Keep those rows
    // outside every ordinary lookup, including the cached native Home path.
    pub fn refresh_ownership(&mut self) {
        let Some(profile) = self.profile() else {
            return;
        };
        let ledger = Ledger::load(profile);
        self.bots.append(&mut self.fenced);
        (self.fenced, self.bots) = std::mem::take(&mut self.bots)
            .into_iter()
            // Never expose a just-written batch for deletion before its
            // independent registration receipt survives a restart.
            .partition(|b| {
                ledger.as_ref().map_or(true, |l| {
                    l.blocked(&b.id)
                        || (b.ownership_receipt.is_some() && l.registration_pending(&b.id))
                })
            });
        self.home_gates
            .retain(|id, _| self.bots.iter().any(|b| &b.id == id));
    }

    pub fn fenced_records(&self, claim: &Claim) -> Vec<BotRecord> {
        self.fenced
            .iter()
            .filter(|b| claim.bots.contains(&b.id))
            .cloned()
            .collect()
    }

    fn ownership_check(
        &self,
        claim: &Claim,
        phase: Phase,
        records: &[BotRecord],
    ) -> Result<bool, String> {
        let profile = self.profile().ok_or_else(conflict)?;
        let ledger = Ledger::load(profile).map_err(|_| conflict())?;
        let entry = ledger.get(&claim.operation).ok_or_else(conflict)?;
        let ids: BTreeSet<_> = records.iter().map(|b| b.id.clone()).collect();
        if !self.complete
            || self.dirty
            || ids != claim.bots
            || ids.len() != records.len()
            || entry.claim != *claim
            || entry.phase != phase
        {
            return Err(conflict());
        }
        Ok(entry.registered == Some(true))
    }

    fn check_registry(&self) -> Result<(), String> {
        let file = self.file.as_ref().ok_or_else(conflict)?;
        let current = Bots::new(Some(file.clone()));
        if !current.complete
            || current.all() != self.all()
            || current.fenced != self.fenced
            || crate::disk::saves::SAVES.waiting_for_space(file)
        {
            return Err(conflict());
        }
        Ok(())
    }

    // A Publishing retry may follow a successful bots.json write. Prove
    // membership from the exact operation on disk without replaying old rows.
    pub fn confirm_registration(
        &self,
        claim: &Claim,
        records: &[BotRecord],
        receipt: &str,
    ) -> Result<(), String> {
        let registered = self.ownership_check(claim, Phase::Active, records)?;
        self.check_registry()?;
        if claim.bots.iter().all(|id| {
            self.bots
                .iter()
                .chain(&self.fenced)
                .find(|bot| &bot.id == id)
                .map_or(registered, |bot| {
                    bot.ownership_receipt.as_deref() == Some(receipt)
                })
        }) {
            Ok(())
        } else {
            Err(conflict())
        }
    }

    fn replace_registry(&mut self, mut next: Vec<BotRecord>, claim: &Claim) -> Result<(), String> {
        self.check_registry()?;
        let file = self.file.as_ref().ok_or_else(conflict)?;
        #[cfg(test)]
        if self.fail_writes {
            return Err(conflict());
        }
        next.extend(
            self.fenced
                .iter()
                .filter(|b| !claim.bots.contains(&b.id))
                .cloned(),
        );
        let bytes = serde_json::to_vec(&next).map_err(|_| conflict())?;
        crate::disk::saves::SAVES
            .commit(file, &bytes, 0o600)
            .map_err(|e| e.message)?;
        self.home_gates
            .retain(|id, _| next.iter().any(|bot| &bot.id == id));
        self.bots = next;
        self.fenced.clear();
        self.refresh_ownership();
        Ok(())
    }

    fn archive_path(&self, claim: &Claim) -> Result<PathBuf, String> {
        let profile = self.profile().ok_or_else(conflict)?;
        let id = momo_base::sha256_hex(claim.operation.as_bytes());
        let path = profile.join(format!("parked-bots-{id}.json"));
        match path.symlink_metadata() {
            Ok(m) if m.is_file() && !crate::fs::disk::linked(&m) => Ok(path),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(path),
            _ => Err(conflict()),
        }
    }

    /// Local recovery only. These records include private session bindings
    /// and must never be included in the wire payload.
    pub fn parked_records(&self, claim: &Claim) -> Result<Vec<BotRecord>, String> {
        let bytes = std::fs::read(self.archive_path(claim)?).map_err(|_| conflict())?;
        let saved: LocalCopy = serde_json::from_slice(&bytes).map_err(|_| conflict())?;
        if &saved.claim != claim || saved.checksum != checksum(claim, &saved.records)? {
            return Err(conflict());
        }
        Ok(saved.records)
    }

    /// Called after the complete source snapshot has been durably archived
    /// and the execution fence has been written. Reopening cannot re-advertise
    /// these IDs, even in an older build that knows nothing about the fence.
    pub fn park_owned(&mut self, claim: &Claim, records: &[BotRecord]) -> Result<(), String> {
        self.refresh_ownership();
        self.ownership_check(claim, Phase::Sealed, records)?;
        let present: Vec<_> = self
            .fenced
            .iter()
            .filter(|b| claim.bots.contains(&b.id))
            .cloned()
            .collect();
        if !present.is_empty() && present != records {
            return Err(conflict());
        }
        let archive = self.archive_path(claim)?;
        if archive.try_exists().map_err(|_| conflict())? {
            if self.parked_records(claim)? != records {
                return Err(conflict());
            }
        } else if present.is_empty() {
            return Err(conflict());
        }
        // A previous sync failure can leave the bytes visible. Reconfirm
        // durability before removing anything from the active registry.
        let copy = LocalCopy {
            claim: claim.clone(),
            records: records.to_vec(),
            checksum: checksum(claim, records)?,
        };
        crate::disk::tree::write_durable_bytes(
            &archive,
            &serde_json::to_vec(&copy).map_err(|_| conflict())?,
            Some(0o600),
            0o700,
        )
        .map_err(|e| e.message)?;
        if self.parked_records(claim)? != records {
            return Err(conflict());
        }
        let next = self
            .bots
            .iter()
            .filter(|b| !claim.bots.contains(&b.id))
            .cloned()
            .collect();
        self.replace_registry(next, claim)
    }

    /// First publication or recovery after a lost acknowledgment. A replay
    /// must never undo a later local edit, even to a single field.
    pub fn register_owned(
        &mut self,
        claim: &Claim,
        records: &[BotRecord],
        phase: Phase,
    ) -> Result<(), String> {
        if !matches!(phase, Phase::Active | Phase::Sealed)
            || self.ownership_check(claim, phase, records)?
        {
            return Err(conflict());
        }
        // Reinsert the private copy behind the seal until the room is back.
        if phase == Phase::Sealed
            && (self.parked_records(claim)? != records || !self.fenced_records(claim).is_empty())
        {
            return Err(conflict());
        }
        let mut next = self.bots.clone();
        let mut inserted = 0;
        for record in records {
            if let Some(old) = next.iter().find(|b| b.id == record.id) {
                if old != record {
                    return Err(conflict());
                }
                continue;
            }
            if record.name.trim().is_empty()
                || record.folder.is_empty()
                || record.moving.is_some()
                || next.iter().any(|old| {
                    name(&old.name) == name(&record.name)
                        || name(&old.name) == name(&record.id)
                        || name(&record.name) == name(&old.id)
                        || same_bot_cwd(&old.folder, &record.folder)
                        || record
                            .sessions
                            .iter()
                            .chain(&record.home)
                            .chain(&record.room_chats)
                            .any(|s| old.has_session(s) || old.is_room_chat(s))
                })
            {
                return Err(conflict());
            }
            next.push(record.clone());
            inserted += 1;
        }
        if inserted != 0 && inserted != records.len() {
            return Err(conflict());
        }
        self.replace_registry(next, claim)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn open(root: &Path) -> Bots {
        Bots::new(Some(root.join("bots.json")))
    }

    fn bot(id: &str) -> BotRecord {
        BotRecord {
            id: id.into(),
            name: format!("name-{id}"),
            folder: format!("/synthetic/{id}"),
            paused: id == "idle",
            ..Default::default()
        }
    }

    #[test]
    fn five_ids_move_as_one_registry_commit_and_never_replace_a_resident() {
        let source = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        let (a, b) = (source.path(), target.path());
        let records: Vec<_> = ["first", "second", "third", "fourth", "idle"]
            .map(bot)
            .into();
        let claim = Claim {
            operation: "1".repeat(64),
            peer: "peer".into(),
            room: "room".into(),
            digest: "2".repeat(64),
            bots: records.iter().map(|bot| bot.id.clone()).collect(),
        };
        let mut original = open(a);
        original.add_checked(bot("local")).unwrap();
        for record in &records {
            original.add_checked(record.clone()).unwrap();
        }
        open(b).add_checked(bot("resident")).unwrap();
        Ledger::decide(b, &claim, Phase::Reserved).unwrap();
        assert!(
            open(b)
                .register_owned(&claim, &records, Phase::Active)
                .is_err()
        );
        assert!(original.park_owned(&claim, &records).is_err());
        Ledger::decide(a, &claim, Phase::Sealed).unwrap();
        original.fail_writes = true;
        assert!(original.park_owned(&claim, &records).is_err());
        for mut registry in [original, open(a)] {
            assert_eq!(registry.all(), [bot("local")]);
            assert!(registry.find("first").is_none());
            assert!(registry.home_gate("first").is_none());
            assert_eq!(registry.fenced_records(&claim), records);
        }
        assert!(open(b).add_checked(bot("first")).is_err());
        for _ in 0..2 {
            open(a).park_owned(&claim, &records).unwrap();
        }
        assert_eq!(open(a).all(), [bot("local")]);
        assert_eq!(open(a).parked_records(&claim).unwrap(), records);
        Ledger::decide(b, &claim, Phase::Active).unwrap();
        let mut clashes = records.clone();
        clashes[4].name = "NAME-resident".into();
        assert!(
            open(b)
                .register_owned(&claim, &clashes, Phase::Active)
                .is_err()
        );
        assert_eq!(open(b).all(), [bot("resident")]);
        let mut incoming = open(b);
        incoming.fail_writes = true;
        assert!(
            incoming
                .register_owned(&claim, &records, Phase::Active)
                .is_err()
        );
        assert_eq!(open(b).all().len(), 1);
        for _ in 0..2 {
            open(b)
                .register_owned(&claim, &records, Phase::Active)
                .unwrap();
        }
        assert_eq!(&open(b).all()[1..], records);
        assert!(
            open(a)
                .register_owned(&claim, &records, Phase::Restored)
                .is_err()
        );
    }

    #[test]
    fn restore_requires_the_exact_private_source_copy() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        let claim = Claim {
            operation: "3".repeat(64),
            peer: "peer".into(),
            room: "group".into(),
            digest: "4".repeat(64),
            bots: ["one".to_string()].into(),
        };
        let mut original = bot("one");
        original.home = Some("local-chat".into());
        open(p).add_checked(original.clone()).unwrap();
        Ledger::decide(p, &claim, Phase::Sealed).unwrap();
        open(p)
            .park_owned(&claim, std::slice::from_ref(&original))
            .unwrap();
        let saved = open(p).parked_records(&claim).unwrap();
        assert!(
            open(p)
                .register_owned(&claim, &saved, Phase::Restored)
                .is_err()
        );
        assert!(
            open(p)
                .register_owned(&claim, &[bot("one")], Phase::Sealed)
                .is_err()
        );
        open(p)
            .register_owned(&claim, &saved, Phase::Sealed)
            .unwrap();
        assert!(open(p).all().is_empty());
        assert_eq!(open(p).fenced_records(&claim), saved);
        Ledger::decide(p, &claim, Phase::Restored).unwrap();
        assert!(
            open(p)
                .register_owned(&claim, &saved, Phase::Restored)
                .is_err()
        );
        assert_eq!(open(p).all(), [original]);
        std::fs::write(open(p).archive_path(&claim).unwrap(), b"{}").unwrap();
        assert!(open(p).parked_records(&claim).is_err());
    }
}
