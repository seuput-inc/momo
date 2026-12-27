//! Existing pages provide the evidence for a refactor. Only a clean,
//! synchronized head may enter the same election as a proposal batch.
use super::*;
use crate::home_repo::curator::{REFACTOR_LIMIT, RefactorPair};
use crate::home_repo::inbox::LAST_REFACTOR;
use crate::home_repo::repository::Local;
use momo_base::{clock::wall_ms, sha256_hex};

const IDLE_MS: u64 = 15 * 60 * 1000;
const COOLDOWN_MS: u64 = 24 * 60 * 60 * 1000;

impl Local {
    /// The normal background sync already runs every two minutes. Sample
    /// idleness there without introducing a second timer or model calls.
    fn due_for_refactor(&mut self, head: &str, idle_ms: u64, now: u64) -> Result<bool> {
        if idle_ms == 0 || self.inbox.count()? != 0 {
            self.idle = None;
            return Ok(false);
        }
        let since = match &self.idle {
            Some((seen, since)) if seen == head && *since <= now => *since,
            _ => {
                self.idle = Some((head.into(), now));
                return Ok(false);
            }
        };
        if idle_ms < IDLE_MS || now - since < IDLE_MS {
            return Ok(false);
        }
        let last = self.inbox.get::<(u64, String)>(LAST_REFACTOR)?;
        Ok(last.is_none_or(|(at, seen)| seen != head && now.saturating_sub(at) >= COOLDOWN_MS))
    }
}

#[derive(Default)]
struct Batch {
    edits: Vec<DocumentEdit>,
    actions: usize,
    pairs: Vec<RefactorPair>,
    choices: Vec<Vec<DocumentEdit>>,
}

impl Batch {
    fn plan(local: &Local, now: u64, ai: bool) -> Result<Self> {
        let mut batch = Self::default();
        let (mut files, mut bytes) = (0, 0);
        for repair in local.index.repairs(now, ai)? {
            let patch = match local.index.patch(repair) {
                // Conservative skips, e.g. an ambiguous YAML header or
                // a pair that cannot fit completely in an adviser request.
                Err(Error::Forbidden) => continue,
                result => result?,
            };
            let size: usize = patch.edits.iter().map(|edit| edit.markdown.len()).sum();
            if files + patch.edits.len() > REFACTOR_LIMIT
                || firewall::validate_batch(bytes + size).is_err()
                || patch
                    .edits
                    .iter()
                    .any(|edit| edit.markdown.len() > firewall::FILE_LIMIT)
            {
                continue;
            }
            files += patch.edits.len();
            bytes += size;
            if let Some(pair) = patch.pair {
                batch.pairs.push(pair);
                batch.choices.push(patch.edits);
            } else {
                batch.edits.extend(patch.edits);
                batch.actions += 1;
            }
        }
        Ok(batch)
    }

    fn select(
        &mut self,
        job: &Sync<'_>,
        flight: &mut Flight<'_>,
        claim: &Claim<'_>,
    ) -> Result<Engine> {
        if self.pairs.is_empty()
            || flight.asked
            || Engine::selected(job.port.model()) == Engine::Rules
        {
            return Ok(Engine::Rules);
        }
        for pair in &self.pairs {
            pair.check()?;
        }
        flight.binding.live(job.access)?;
        let answer = flight.unlocked(job, claim, || {
            job.port.advise_refactor(&claim.lease, &self.pairs)
        })?;
        if let Ok(advice) = answer
            && !advice.merge.is_empty()
            && advice.valid(self.choices.len())
        {
            let engine = Engine::selected(Some(advice.model));
            if engine != Engine::Rules {
                for id in advice.merge {
                    self.edits.append(&mut self.choices[id]);
                    self.actions += 1;
                }
                return Ok(engine);
            }
        }
        Ok(Engine::Rules)
    }
}

impl Binding {
    pub(super) fn still_idle(&self, job: &Sync<'_>) -> Result<bool> {
        if job.background
            && (job.port.idle_ms() < IDLE_MS || self.local.relock().inbox.count()? != 0)
        {
            self.local.relock().idle = None;
            return Ok(false);
        }
        Ok(true)
    }

    pub(super) fn refactor(&self, job: &Sync<'_>, flight: &mut Flight<'_>) -> Result<usize> {
        let now = wall_ms();
        let idle_ms = if job.background {
            job.port.idle_ms()
        } else {
            0
        };
        let head = {
            let mut local = self.local.relock();
            if !local.index_ready || local.sync != SyncState::Clean || local.inbox.dirty()? {
                local.idle = None;
                if job.background {
                    return Ok(0);
                }
                return Err(Error::RevisionConflict);
            }
            let head = local
                .inbox
                .get::<String>("head")?
                .ok_or(Error::NotConnected)?;
            if job.background && !local.due_for_refactor(&head, idle_ms, now)? {
                return Ok(0);
            }
            head
        };
        let ai = Engine::selected(job.port.model()) != Engine::Rules;
        let mut batch = Batch::plan(&self.local.relock(), now, ai)?;
        self.live(job.access)?;
        if batch.actions == 0 && batch.pairs.is_empty() {
            self.local.relock().inbox.put(LAST_REFACTOR, &(now, head))?;
            return Ok(0);
        }
        let key = sha256_hex(format!("refactor:{head}").as_bytes());
        let Some(claim) = self.elect(job, head, vec![key], Vec::new())? else {
            return Ok(0);
        };
        let outcome = (|| {
            self.begin_claim(job, &claim)?;
            if !self.still_idle(job)? {
                return Ok(0);
            }
            // Reserve the attempt before leaving for inference. Crashes,
            // malformed replies and no-op advice cannot spend again on a poll.
            if !batch.pairs.is_empty() {
                self.local
                    .relock()
                    .inbox
                    .put(LAST_REFACTOR, &(now, &claim.election.head))?;
            }
            let engine = batch.select(job, flight, &claim)?;
            if batch.edits.is_empty() || !self.still_idle(job)? {
                return Ok(0);
            }
            let edits = self.validate_edits(batch.edits)?;
            self.apply_claim(job, &claim, edits, engine)?;
            Ok(batch.actions)
        })();
        self.local.relock().inbox.release(&claim)?;
        outcome
    }
}
