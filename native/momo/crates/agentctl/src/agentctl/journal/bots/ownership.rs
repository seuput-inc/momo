//! Only the authenticated room coordinator supplies claims. Source records
//! stay local (including handles and folder identities). Do not run ordinary
//! deletion, folder cleanup, kickoff, or worker delivery for a move.
use super::{BotRecord, Bots, same_bot_cwd};
use crate::agentctl::journal::ownership::{Claim, Ledger, Phase};
use std::collections::BTreeSet;

fn conflict() -> String {
    "The bot registry changed or a bot identity is already in use.".into()
}

fn name(value: &str) -> String {
    crate::paths::nfc(value.trim()).to_lowercase()
}

impl Bots {
    fn ownership_check(
        &self,
        claim: &Claim,
        phase: Phase,
        records: &[BotRecord],
    ) -> Result<(), String> {
        let profile = self.profile().ok_or_else(conflict)?;
        let ledger = Ledger::load(profile).map_err(|_| conflict())?;
        let ids: BTreeSet<_> = records.iter().map(|b| b.id.clone()).collect();
        if !self.complete
            || self.dirty
            || ids != claim.bots
            || ids.len() != records.len()
            || !ledger
                .get(&claim.operation)
                .is_some_and(|entry| entry.claim == *claim && entry.phase == phase)
        {
            return Err(conflict());
        }
        Ok(())
    }

    fn replace_registry(&mut self, next: Vec<BotRecord>) -> Result<(), String> {
        let file = self.file.as_ref().ok_or_else(conflict)?;
        let current = Bots::new(Some(file.clone()));
        if !current.complete
            || current.all() != self.all()
            || crate::disk::saves::SAVES.waiting_for_space(file)
        {
            return Err(conflict());
        }
        #[cfg(test)]
        if self.fail_writes {
            return Err(conflict());
        }
        let bytes = serde_json::to_vec(&next).map_err(|_| conflict())?;
        crate::disk::saves::SAVES
            .commit(file, &bytes, 0o600)
            .map_err(|e| e.message)?;
        self.home_gates
            .retain(|id, _| next.iter().any(|bot| &bot.id == id));
        self.bots = next;
        Ok(())
    }

    /// Called after the complete source records have been durably archived
    /// and the execution fence has been written. Reopening cannot re-advertise
    /// these IDs, even in an older build that knows nothing about the fence.
    pub fn park_owned(&mut self, claim: &Claim, records: &[BotRecord]) -> Result<(), String> {
        self.ownership_check(claim, Phase::Sealed, records)?;
        let present: Vec<_> = self
            .bots
            .iter()
            .filter(|b| claim.bots.contains(&b.id))
            .cloned()
            .collect();
        if !present.is_empty() && present != records {
            return Err(conflict());
        }
        let next = self
            .bots
            .iter()
            .filter(|b| !claim.bots.contains(&b.id))
            .cloned()
            .collect();
        self.replace_registry(next)
    }

    /// First publication or recovery after a lost acknowledgment. A replay
    /// must never undo a later local edit, even to a single field.
    pub fn register_owned(
        &mut self,
        claim: &Claim,
        records: &[BotRecord],
        phase: Phase,
    ) -> Result<(), String> {
        if !matches!(phase, Phase::Active | Phase::Restored) {
            return Err(conflict());
        }
        self.ownership_check(claim, phase, records)?;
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
        self.replace_registry(next)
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
        assert_eq!(open(a).all().len(), 6);
        for _ in 0..2 {
            open(a).park_owned(&claim, &records).unwrap();
        }
        assert_eq!(open(a).all(), [bot("local")]);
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
}
