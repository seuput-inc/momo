//! SQLite WAL is the write-ahead record for two independent operations:
//! local file replacement and remote publication. Never discard it on an
//! indexing failure or use a transport error as evidence that a push failed.
use std::path::Path;
use std::time::Duration;

use momo_base::clock::wall_ms;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use super::curator::{Claim, Engine, EvidenceKind, JitHits, Kind, Proposal, Record, Submission};
use super::diagnostics::{LearningOutcome, Pipeline};
use super::{Error, Result, firewall, open_database};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Edit {
    pub path: String,
    pub text: Option<String>,
    pub resolved: Option<String>,
}

impl Edit {
    pub fn blob(&self) -> Option<String> {
        self.text
            .as_ref()
            .map(|text| firewall::blob(text.as_bytes()))
    }
    pub fn check(&self) -> Result<()> {
        match &self.text {
            Some(text) => firewall::validate_file(&self.path, text.as_bytes()),
            None => firewall::check_path(&self.path),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Conflict {
    pub path: String,
    pub base: Option<String>,
    pub local: Option<String>,
    pub remote: Option<String>,
    pub remote_head: String,
    /// The competing content was written by another editor during a save.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub working_tree: bool,
}

/// Durable before the first file operation. A rename publishes the new file
/// first, then removes the old one only if its revision still matches.
#[derive(Serialize, Deserialize)]
pub(super) struct Intent {
    pub op_id: String,
    pub fingerprint: String,
    pub writes: Vec<(Option<String>, Edit)>,
}

/// The commit object is pinned locally before this record is written. A
/// confirmed plan is replayable without any network or a second commit.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Publication {
    pub oid: String,
    pub parent: Option<String>,
    pub confirmed: bool,
    // Only these exact revisions may be retired on confirmation. A later
    // offline save must stay queued, even if it touches the same path.
    pub edits: Vec<Edit>,
    pub keys: Vec<String>,
    #[serde(default)]
    pub origin: Origin,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub curator: Option<Engine>,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(super) enum Origin {
    #[default]
    Normal,
    Refactor,
    Revert,
}

pub(super) struct Inbox(Connection, pub(super) Pipeline);

impl Drop for Inbox {
    fn drop(&mut self) {
        self.flush_outcomes();
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Recheck {
    Retry,
    ReplaceExpired,
    Queued,
    Published,
}

// A new session or delivery envelope is not a second execution. Earlier
// hosts did not name the execution separately from the attestation.
fn execution(proof: &str) -> String {
    let envelope = serde_json::from_str::<Value>(proof).ok();
    let run = envelope
        .as_ref()
        .and_then(|value| value["execution"].as_str())
        .filter(|run| !run.is_empty())
        .unwrap_or(proof);
    momo_base::sha256_hex(run.as_bytes())
}

pub(super) const LAST_REFACTOR: &str = "curator.lastRefactor";
// Wake early without shrinking a single curator run or changing priority order.
const TRIGGER_COUNT: i64 = 3;
const TRIGGER_AGE_MS: u64 = 10 * 60 * 1000;
const MAX_AGE_MS: u64 = 6 * 60 * 60 * 1000;
const BATCH: i64 = 10;
const RECENT: &str = "curator.recent";
const PUSH_RETRY: &str = "curator.pushRetry";
const FIRST_RETRY_MS: u64 = 2 * 60_000;
const MAX_RETRY_MS: u64 = 60 * 60_000;

fn receipt_engine(raw: &str) -> Result<Engine> {
    let engine: Engine = decoded(raw)?;
    if let Engine::Ai { model } = &engine {
        firewall::validate_text(model)?;
    }
    Ok(engine)
}

// Keep the priority bit beside the existing journal. Corrections already
// queued by earlier versions retain their urgency without a migration.
const QUEUE: &str = "SELECT p.key, p.created, p.submission, healed.key IS NOT NULL AS healed,
    (healed.key IS NOT NULL OR priority.key IS NOT NULL OR json_extract(p.submission, '$.proposal.kind')='correction') AS urgent
    FROM proposals p LEFT JOIN state priority ON priority.key='curator.priority.'||p.key
    LEFT JOIN state healed ON healed.key='curator.healed.'||p.key
    WHERE p.state='queued'";

fn clear_priority(db: &Connection, key: &str) -> Result<()> {
    db.execute("DELETE FROM state WHERE key='curator.priority.'||?1", [key])?;
    Ok(())
}

fn placeholder(kind: Kind) -> Submission {
    Submission {
        source: "…".into(),
        proof: "…".into(),
        proposal: Proposal {
            kind,
            title: "…".into(),
            problem: "…".into(),
            resolution: "…".into(),
            applies_to: Vec::new(),
            evidence: vec!["…".into()],
            suggested_links: Vec::new(),
        },
    }
}

fn integer(value: u64) -> Result<i64> {
    i64::try_from(value).map_err(|_| Error::InvalidPath)
}

fn encoded(value: &impl Serialize) -> Result<String> {
    serde_json::to_string(value).map_err(|_| Error::RemoteRejected)
}

fn decoded<T: DeserializeOwned>(text: &str) -> Result<T> {
    serde_json::from_str(text).map_err(|_| Error::RemoteRejected)
}

fn set(db: &Connection, key: &str, value: &impl Serialize) -> Result<()> {
    db.execute(
        "INSERT OR REPLACE INTO state VALUES(?1,?2)",
        params![key, encoded(value)?],
    )?;
    Ok(())
}

impl Inbox {
    pub fn open(path: &Path) -> Result<Self> {
        let mut db = open_database(path)?;
        let mode: String = db.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
        if mode != "wal" {
            return Err(Error::RemoteRejected);
        }
        db.execute_batch("PRAGMA synchronous=FULL; PRAGMA wal_autocheckpoint=256; PRAGMA journal_size_limit=1048576;")?;
        let version: u32 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version > 1 {
            return Err(Error::RemoteRejected);
        }
        let tx = db.transaction()?;
        tx.execute_batch(include_str!("inbox.sql"))?;
        // A process died before a publication was durably prepared. A later
        // owner must acquire a fresh lease. Never reset an ambiguous push.
        tx.execute("UPDATE proposals SET state='queued' WHERE state IN ('claimed','validated','prepared','committing') AND oid IS NULL",[])?;
        tx.execute("UPDATE leader SET token=NULL", [])?;
        tx.commit()?;
        let inbox = Self(db, Pipeline::default());
        // Losing optional diagnostics must never block the durable queue.
        if let Ok(Some(recent)) = inbox.get(RECENT) {
            inbox.1.restore(recent);
        }
        Ok(inbox)
    }

    pub fn flush_outcomes(&self) {
        self.1.flush(|recent| self.put(RECENT, recent));
    }

    #[cfg(test)]
    pub fn set_read_only(&self, enabled: bool) {
        self.0.pragma_update(None, "query_only", enabled).unwrap();
    }

    pub fn get<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        let text: Option<String> = self
            .0
            .query_row("SELECT value FROM state WHERE key=?1", [key], |r| r.get(0))
            .optional()?;
        text.as_deref().map(decoded).transpose()
    }

    pub fn put(&self, key: &str, value: &impl Serialize) -> Result<()> {
        set(&self.0, key, value)
    }

    pub fn jit_hits(&self) -> Result<u64> {
        Ok(self
            .get::<JitHits>(&Record::Jit.key())?
            .unwrap_or_default()
            .recent(wall_ms()))
    }

    pub fn remove(&self, key: &str) -> Result<()> {
        self.0.execute("DELETE FROM state WHERE key=?1", [key])?;
        Ok(())
    }

    pub fn edits(&self) -> Result<Vec<Edit>> {
        let mut statement = self
            .0
            .prepare("SELECT path,content,resolved_head FROM edits ORDER BY path")?;
        let rows = statement.query_map([], |row| {
            Ok(Edit {
                path: row.get(0)?,
                text: row.get(1)?,
                resolved: row.get(2)?,
            })
        })?;
        let mut edits = Vec::new();
        for row in rows {
            let edit = row?;
            edit.check()?;
            edits.push(edit);
        }
        Ok(edits)
    }

    pub fn dirty(&self) -> Result<bool> {
        Ok(self.0.query_row("SELECT EXISTS(SELECT 1 FROM edits) OR EXISTS(SELECT 1 FROM state WHERE key IN ('writing','publication'))",[],|r|r.get(0))?)
    }

    pub fn receipt(&self, id: &str, fingerprint: &str) -> Result<Option<String>> {
        let row: Option<(String, String)> = self
            .0
            .query_row(
                "SELECT request_hash,blob FROM operations WHERE op_id=?1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        match row {
            None => Ok(None),
            Some((hash, blob)) if hash == fingerprint => Ok(Some(blob)),
            Some(_) => Err(Error::RevisionConflict),
        }
    }

    pub fn conflicts(&self) -> Result<Vec<Conflict>> {
        Ok(self.get("conflicts")?.unwrap_or_default())
    }

    /// Retire the journal and record each applied edit or its competing
    /// versions atomically. Only a complete write earns a success receipt.
    pub fn finish_save(
        &mut self,
        intent: &Intent,
        interrupted: Vec<Conflict>,
    ) -> Result<Option<String>> {
        let mut conflicts = self.conflicts()?;
        let blob = if interrupted.is_empty() {
            Some(
                intent
                    .writes
                    .first()
                    .and_then(|(_, edit)| edit.blob())
                    .ok_or(Error::InvalidPath)?,
            )
        } else {
            None
        };
        let tx = self.0.transaction()?;
        for (_, edit) in &intent.writes {
            conflicts.retain(|c| c.path != edit.path);
            if interrupted.iter().any(|c| c.path == edit.path) {
                continue;
            }
            tx.execute(
                "INSERT OR REPLACE INTO edits VALUES(?1,?2,?3)",
                params![edit.path, edit.text, edit.resolved],
            )?;
        }
        conflicts.extend(interrupted);
        set(&tx, "conflicts", &conflicts)?;
        if let Some(blob) = &blob {
            tx.execute(
                "INSERT INTO operations VALUES(?1,?2,?3)",
                params![intent.op_id, intent.fingerprint, blob],
            )?;
        }
        tx.execute("DELETE FROM state WHERE key='writing'", [])?;
        tx.commit()?;
        Ok(blob)
    }

    /// Retain the reason locally, never the rejected document, credential or
    /// attestation. An identical retry cannot generate another history row.
    pub fn quarantine(&self, key: &str, kind: Kind, reason: &str) -> Result<bool> {
        let changed = self.0.execute(
            "INSERT INTO proposals(key,submission,created,state,reason) VALUES(?1,?2,?3,'rejected',?4)
             ON CONFLICT(key) DO UPDATE SET submission=excluded.submission,
                state='rejected', reason=excluded.reason WHERE proposals.state='queued'",
            params![key,encoded(&placeholder(kind))?,integer(wall_ms())?,reason],
        )? != 0;
        if changed {
            clear_priority(&self.0, key)?;
            self.1.rejected(reason);
            self.flush_outcomes();
        }
        Ok(changed)
    }

    /// A completed worker can attest to already queued checks from the
    /// same source. Only the proof may change, never the admitted document.
    pub fn seal_queued(
        &mut self,
        source: &str,
        seal: impl Fn(&str) -> Option<String>,
    ) -> Result<()> {
        let tx = self.0.transaction()?;
        let candidates = tx
            .prepare(
                "SELECT key,submission FROM proposals
            WHERE state='queued' AND json_extract(submission,'$.source')=?1",
            )?
            .query_map([source], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (key, data) in candidates {
            let mut row: Submission = decoded(&data)?;
            if let Some(proof) = seal(&row.proof) {
                row.proof = proof;
                if row.key()? != key {
                    return Err(Error::Forbidden);
                }
                tx.execute(
                    "UPDATE proposals SET submission=?1 WHERE key=?2 AND state='queued'",
                    params![encoded(&row)?, key],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Replays and permanent refusals need no attestation lookup. Do not
    /// change claimed rows or a publication awaiting ancestry confirmation.
    pub fn recheck(&self, submission: &Submission) -> Result<Option<(Recheck, Submission)>> {
        // Sharing a conclusion is never a second independent verification.
        if submission.proposal.observation() {
            return Ok(None);
        }
        let key = submission.key()?;
        let run = execution(&submission.proof);
        let row: Option<(String, String)> = self.0.query_row(
            "SELECT state,submission FROM proposals
             WHERE key=?1 AND (state IN ('queued','published') OR
                (state='rejected' AND reason IN ('invalid_evidence','evidence_expired','failed_check')))
             AND NOT EXISTS(SELECT 1 FROM rechecks WHERE proposal=?1 AND execution=?2)",
            params![key, run],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional()?;
        let Some((state, data)) = row else {
            return Ok(None);
        };
        let prior: Submission = decoded(&data)?;
        if execution(&prior.proof) == run {
            return Ok(None);
        }
        let check = match state.as_str() {
            "rejected" => Recheck::Retry,
            "queued" => Recheck::Queued,
            "published" => Recheck::Published,
            _ => return Ok(None),
        };
        Ok(Some((check, prior)))
    }

    pub fn propose(
        &mut self,
        submission: &Submission,
        priority: bool,
        healed: bool,
        verified: Option<(Recheck, String)>,
    ) -> Result<(String, bool)> {
        let key = submission.key()?;
        // Verification ran without the binding lock. The previous proposal
        // may have been retried, published or quarantined in the meantime.
        let recheck = match &verified {
            Some((checked, prior)) => self.recheck(submission)?.and_then(|(current, row)| {
                (row.proof == *prior
                    && (*checked == current
                        || (*checked == Recheck::ReplaceExpired && current == Recheck::Queued)))
                    .then_some(*checked)
            }),
            None => None,
        };
        let tx = self.0.transaction()?;
        let inserted = tx.execute(
            "INSERT INTO proposals(key,submission,created,state) VALUES(?1,?2,?3,'queued')
             ON CONFLICT(key) DO UPDATE SET submission=excluded.submission, created=excluded.created,
               state='queued', reason=NULL, oid=NULL, acknowledged=0
             WHERE (?4 AND proposals.state='rejected') OR (?5 AND proposals.state='queued')",
            params![key,encoded(submission)?,integer(wall_ms())?,recheck == Some(Recheck::Retry),
                recheck == Some(Recheck::ReplaceExpired)],
        )?;
        if inserted != 0 {
            if matches!(recheck, Some(Recheck::Retry | Recheck::ReplaceExpired)) {
                tx.execute("DELETE FROM rechecks WHERE proposal=?1", [&key])?;
                tx.execute("DELETE FROM state WHERE key='curator.healed.'||?1", [&key])?;
            }
            if healed {
                set(&tx, &format!("curator.healed.{key}"), &true)?;
            }
        }
        // Keep the newest proof on a queued proposal without postponing
        // its deadline. Record the displaced pass, so replaying it cannot
        // overwrite the latest one or count as a third verification.
        let additional = match (recheck, verified) {
            (Some(Recheck::Queued), Some((_, prior))) => {
                tx.execute(
                    "UPDATE proposals SET submission=?2 WHERE key=?1 AND state='queued'",
                    params![key, encoded(submission)?],
                )?;
                if healed {
                    set(&tx, &format!("curator.healed.{key}"), &true)?;
                }
                Some(execution(&prior))
            }
            (Some(Recheck::Published), _) => Some(execution(&submission.proof)),
            _ => None,
        };
        let reinforced = additional.is_some()
            && tx.execute(
                "INSERT OR IGNORE INTO rechecks(proposal,execution) VALUES(?1,?2)",
                params![key, additional],
            )? != 0;
        let promoted = priority
            && tx.execute(
                "INSERT OR IGNORE INTO state SELECT 'curator.priority.'||key,'true'
             FROM proposals WHERE key=?1 AND state='queued'",
                [&key],
            )? != 0;
        tx.commit()?;
        if inserted != 0 {
            self.1.queued();
        } else if !promoted && !reinforced {
            self.1.outcome(LearningOutcome::Duplicates);
        }
        self.flush_outcomes();
        Ok((key, inserted != 0 || promoted || reinforced))
    }

    /// Fold a manual trigger into the current batch. If it publishes before
    /// the next wake, the same transaction clears the retry.
    pub fn expedite(&self) -> Result<bool> {
        Ok(self.0.execute(
            "INSERT OR IGNORE INTO state SELECT 'curator.priority.'||key,'true'
             FROM proposals WHERE state NOT IN ('published','rejected')
             ORDER BY state='queued',created,key LIMIT 1",
            [],
        )? != 0)
    }

    pub fn count(&self) -> Result<u64> {
        let count: i64 = self.0.query_row(
            "SELECT count(*) FROM proposals WHERE state NOT IN ('published','rejected')",
            [],
            |r| r.get(0),
        )?;
        u64::try_from(count).map_err(|_| Error::RemoteRejected)
    }

    pub fn repeated_check(&self, key: &str) -> Result<Option<(bool, Proposal)>> {
        let row: Option<(bool, String)> = self
            .0
            .query_row(
                "SELECT p.state='published',p.submission FROM proposals p
             WHERE p.key=?1 AND p.state!='rejected' AND
                EXISTS(SELECT 1 FROM rechecks r WHERE r.proposal=p.key)",
                [key],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        row.map(|(published, data)| Ok((published, decoded::<Submission>(&data)?.proposal)))
            .transpose()
    }

    pub fn quarantined(&self) -> Result<u64> {
        // Exclude invalid evidence and ordinary planner or permission
        // refusals. Never decode rejected proposal text to compute a count.
        let count: i64 = self.0.query_row(
            "SELECT count(*) FROM proposals WHERE state='rejected' AND reason IN (?1,?2,?3)",
            [
                Error::SecretDetected.code(),
                Error::TooLarge.code(),
                Error::InvalidPath.code(),
            ],
            |row| row.get(0),
        )?;
        u64::try_from(count).map_err(|_| Error::RemoteRejected)
    }

    pub fn remaining(&self, now: u64) -> Result<Option<Duration>> {
        // A confirmed refusal delays only automatic curation. Owner sync
        // still reconciles the unknown publication before the next vote.
        if let Some((at, delay)) = self.get::<(u64, u64)>(PUSH_RETRY)?
            && (self.retrying("unknown")? || self.retrying("queued")?)
        {
            let remaining = at.saturating_add(delay).saturating_sub(now);
            // A wall clock correction must not stall the queue indefinitely.
            return Ok(Some(Duration::from_millis(if now < at {
                0
            } else {
                remaining
            })));
        }
        let (oldest, ready): (Option<i64>, bool) = self.0.query_row(
            &format!("SELECT min(created),count(*)>=?1 OR coalesce(max(urgent),0) FROM ({QUEUE} LIMIT ?1)"),
            [TRIGGER_COUNT],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let oldest = oldest
            .map(u64::try_from)
            .transpose()
            .map_err(|_| Error::RemoteRejected)?;
        Ok(oldest.map(|created| {
            if ready {
                Duration::ZERO
            } else {
                Duration::from_millis(created.saturating_add(TRIGGER_AGE_MS).saturating_sub(now))
            }
        }))
    }

    pub fn due(&self) -> Result<bool> {
        Ok(self.remaining(wall_ms())? == Some(Duration::ZERO))
    }

    pub fn list(
        &self,
        history: bool,
        limit: usize,
        offset: usize,
        private: impl Fn(&Submission) -> bool,
    ) -> Result<Value> {
        let limit = limit.clamp(1, 100);
        let mut statement = self.0.prepare(
            "SELECT p.submission,p.created,p.state,p.oid,p.reason,engine.value,healed.key IS NOT NULL,
             CASE WHEN p.state='published' THEN 1 + (SELECT count(*) FROM rechecks WHERE proposal=p.key) END
             FROM proposals p
             LEFT JOIN state engine ON engine.key='curator.engine.'||p.key
             LEFT JOIN state healed ON healed.key='curator.healed.'||p.key
             WHERE (p.state IN ('published','rejected'))=?1
             ORDER BY p.created DESC,p.key LIMIT ?2 OFFSET ?3",
        )?;
        let mut rows = statement.query(params![
            history,
            integer((limit + 1) as u64)?,
            integer(offset as u64)?
        ])?;
        let mut size = 0;
        let mut entries = Vec::new();
        let mut truncated = false;
        while let Some(row) = rows.next()? {
            let data: String = row.get(0)?;
            size += data.len();
            if entries.len() >= limit || firewall::validate_batch(size).is_err() {
                truncated = true;
                break;
            }
            let submission: Submission = decoded(&data)?;
            // Older receipts may predate a stricter local privacy filter.
            // Withhold a newly private pending turn even before the next
            // election. A read cannot change the queue or its counters.
            let safe = submission.check().is_ok() && (history || !private(&submission));
            let evidence = safe.then(|| submission.evidence_kind()).flatten();
            let proposal = if safe {
                submission.proposal
            } else {
                placeholder(submission.proposal.kind).proposal
            };
            let mut receipt = json!({"proposal": proposal, "created":row.get::<_,i64>(1)?,
                "state":row.get::<_,String>(2)?,"commit":row.get::<_,Option<String>>(3)?});
            if let Some(scope) = proposal.source_project() {
                receipt["sourceProject"] = json!(scope);
            }
            if let Some(kind) = evidence {
                receipt["evidenceKind"] = json!(kind);
            }
            if let Some(reason) = row.get::<_, Option<String>>(4)? {
                firewall::validate_text(&reason)?;
                receipt["reason"] = Value::String(reason);
            }
            if let Some(raw) = row.get::<_, Option<String>>(5)? {
                receipt["curator"] = json!(receipt_engine(&raw)?);
            }
            if row.get::<_, bool>(6)? {
                receipt["healed"] = Value::Bool(true);
            }
            if evidence != Some(EvidenceKind::Observation)
                && let Some(count) = row.get::<_, Option<i64>>(7)?
            {
                receipt["verifiedCount"] = json!(count);
            }
            entries.push(receipt);
        }
        // The refactor log and the proposal log use the same offset. When
        // the byte limit cuts the page short, advance both by the actual
        // number of receipts so neither log skips an entry.
        let page = if truncated { entries.len() } else { limit };
        let mut result = json!({"op":if history {"learning"} else {"inbox"}, "receipts":entries,"truncated":truncated});
        if history {
            result["summary"] = self.1.summary(self.count()?);
            let mut query = self.0.prepare(
                "SELECT oid,engine FROM refactors ORDER BY rowid DESC LIMIT ?1 OFFSET ?2",
            )?;
            let mut rows = query.query(params![
                integer((page + 1) as u64)?,
                integer(offset as u64)?
            ])?;
            let mut receipts = Vec::new();
            while let Some(row) = rows.next()? {
                if receipts.len() >= page {
                    truncated = true;
                    break;
                }
                let oid: String = row.get(0)?;
                let engine = receipt_engine(&row.get::<_, String>(1)?)?;
                receipts.push(json!({"commit":oid,"curator":engine}));
            }
            if !receipts.is_empty() {
                result["refactors"] = Value::Array(receipts);
            }
        }
        if truncated && page > 0 {
            result["truncated"] = json!(true);
            result["nextOffset"] = json!(offset.saturating_add(page));
        }
        Ok(result)
    }

    pub fn queued(&self) -> Result<(Vec<Submission>, bool)> {
        // A steady stream of corrections must not starve older submissions.
        let mut query = self.0.prepare(&format!(
            "SELECT key,submission,healed FROM ({QUEUE})
             ORDER BY CASE WHEN created<=?1 THEN 2 ELSE urgent END DESC,created,key LIMIT ?2"
        ))?;
        let mut rows = query.query([integer(wall_ms().saturating_sub(MAX_AGE_MS))?, BATCH])?;
        let mut proposals = Vec::new();
        let mut rejected = Vec::new();
        let mut repaired = false;
        let mut bytes = 0;
        while let Some(row) = rows.next()? {
            // Keep one repaired proposal out of the normal batch. No prefix
            // replay or model failure can affect unrelated submissions.
            let healed = row.get::<_, bool>(2)?;
            if healed && !proposals.is_empty() {
                break;
            }
            let data: String = row.get(1)?;
            bytes += data.len();
            if firewall::validate_batch(bytes).is_err() {
                break;
            }
            let candidate: Submission = decoded(&data)?;
            let key = row.get::<_, String>(0)?;
            match candidate.key() {
                // An older signed submission cannot be rewritten without
                // invalidating its proof. Isolate it before electing a writer.
                Err(error) => {
                    rejected.push((key, candidate.proposal.kind, error));
                    continue;
                }
                Ok(actual) if actual != key => return Err(Error::Forbidden),
                Ok(_) => {}
            }
            proposals.push(candidate);
            if healed {
                repaired = true;
                break;
            }
        }
        drop(rows);
        for (key, kind, error) in rejected {
            self.quarantine(&key, kind, error.code())?;
        }
        Ok((proposals, repaired))
    }

    pub fn reject(&mut self, key: &str, reason: &str) -> Result<()> {
        let tx = self.0.transaction()?;
        let changed = tx.execute(
            "UPDATE proposals SET state='rejected',reason=?2 WHERE key=?1 AND state='queued'",
            params![key, reason],
        )?;
        clear_priority(&tx, key)?;
        tx.commit()?;
        if changed != 0 {
            self.1.rejected(reason);
            self.flush_outcomes();
        }
        Ok(())
    }

    pub fn already_published(&mut self, keys: &[String], oid: &str) -> Result<()> {
        let tx = self.0.transaction()?;
        let mut changed = 0;
        for key in keys {
            changed += tx.execute(
                "UPDATE proposals SET state='published',oid=?2,reason=NULL WHERE key=?1 AND state='queued'",
                params![key, oid],
            )?;
            clear_priority(&tx, key)?;
        }
        tx.commit()?;
        self.1.published(changed);
        self.flush_outcomes();
        Ok(())
    }

    pub fn duplicates(&mut self, keys: &[String]) -> Result<()> {
        let tx = self.0.transaction()?;
        for key in keys {
            if tx.execute(
                "UPDATE proposals SET state='rejected',reason='duplicate',oid=NULL
                 WHERE key=?1 AND state='committing' AND oid IS NULL",
                [key],
            )? != 1
            {
                return Err(Error::CuratorBusy);
            }
            clear_priority(&tx, key)?;
        }
        tx.commit()?;
        for _ in keys {
            self.1.outcome(LearningOutcome::Duplicates);
        }
        self.flush_outcomes();
        Ok(())
    }

    pub fn claim(&mut self, claim: &Claim<'_>) -> Result<()> {
        let tx = self.0.transaction()?;
        if tx.execute(
            "UPDATE leader SET generation=?1,token=?2 WHERE generation<?1 AND token IS NULL",
            params![integer(claim.lease.generation)?, claim.lease.token],
        )? != 1
        {
            return Err(Error::CuratorBusy);
        }
        for key in claim.proposal_keys() {
            if tx.execute(
                "UPDATE proposals SET state='claimed' WHERE key=?1 AND state='queued'",
                [key],
            )? != 1
            {
                return Err(Error::CuratorBusy);
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn transition(&mut self, claim: &Claim<'_>, from: &str, to: &str) -> Result<()> {
        let tx = self.0.transaction()?;
        // A refactor has a ballot key but no proposal rows. Fence both kinds
        // of batch against the same local leader inside the transaction.
        if !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM leader WHERE generation=?1 AND token=?2)",
            params![integer(claim.lease.generation)?, claim.lease.token],
            |row| row.get::<_, bool>(0),
        )? {
            return Err(Error::CuratorBusy);
        }
        for key in claim.proposal_keys() {
            if tx.execute(
                "UPDATE proposals SET state=?3 WHERE key=?1 AND state=?2",
                params![key, from, to],
            )? != 1
            {
                return Err(Error::CuratorBusy);
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn release(&mut self, claim: &Claim<'_>) -> Result<()> {
        let tx = self.0.transaction()?;
        if tx.execute(
            "UPDATE leader SET token=NULL WHERE generation=?1 AND token=?2",
            params![integer(claim.lease.generation)?, claim.lease.token],
        )? == 1
        {
            for key in claim.proposal_keys() {
                tx.execute("UPDATE proposals SET state='queued' WHERE key=?1 AND oid IS NULL AND state NOT IN ('published','rejected')",[key])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn record(&mut self, publication: &Publication) -> Result<()> {
        let tx = self.0.transaction()?;
        if publication.origin != Origin::Refactor {
            for key in &publication.keys {
                if tx.execute(
                    "UPDATE proposals SET state='pushing',oid=?2,reason=NULL WHERE key=?1 AND state='committing'",
                    params![key, publication.oid],
                )? != 1
                {
                    return Err(Error::CuratorBusy);
                }
            }
        }
        set(&tx, "publication", publication)?;
        tx.commit()?;
        Ok(())
    }

    pub fn unknown(&self, oid: &str) -> Result<()> {
        self.0.execute(
            "UPDATE proposals SET state='unknown' WHERE oid=?1 AND state='pushing'",
            [oid],
        )?;
        Ok(())
    }

    /// Only a rejected push whose parent was observed again is a failed
    /// attempt. An unreadable remote is still an ambiguous publication.
    pub fn refused_push(&mut self, oid: &str) -> Result<()> {
        let delay = self
            .get::<(u64, u64)>(PUSH_RETRY)?
            .map_or(FIRST_RETRY_MS, |(_, previous)| {
                previous.saturating_mul(2).min(MAX_RETRY_MS)
            });
        let tx = self.0.transaction()?;
        let n = tx.execute(
            "UPDATE proposals SET reason='remote_rejected'
             WHERE oid=?1 AND state='unknown' AND reason IS NULL",
            [oid],
        )?;
        if n != 0 {
            set(&tx, PUSH_RETRY, &(wall_ms(), delay))?;
        }
        tx.commit()?;
        for _ in 0..n {
            self.1.outcome(LearningOutcome::Failed);
        }
        self.flush_outcomes();
        Ok(())
    }

    pub fn retrying(&self, state: &str) -> Result<bool> {
        Ok(self.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM proposals WHERE reason='remote_rejected' AND state=?1)",
            [state],
            |row| row.get(0),
        )?)
    }

    pub fn abandon(&mut self, publication: &Publication) -> Result<()> {
        let tx = self.0.transaction()?;
        tx.execute("UPDATE proposals SET state='queued',oid=NULL WHERE oid=?1 AND state IN ('pushing','unknown')",[&publication.oid])?;
        tx.execute("DELETE FROM state WHERE key='publication'", [])?;
        tx.commit()?;
        Ok(())
    }

    pub fn installed(&mut self, plan: &Publication) -> Result<()> {
        let oid = plan.oid.as_str();
        let tx = self.0.transaction()?;
        let changed = tx.execute("UPDATE proposals SET state='published',reason=NULL WHERE oid=?1 AND state IN ('pushing','unknown')",[oid])?;
        if changed != 0 {
            tx.execute("DELETE FROM state WHERE key=?1", [PUSH_RETRY])?;
        }
        // Record the actual engine only after ancestry confirmation,
        // including recovery of a push whose response was lost.
        if plan.origin == Origin::Refactor {
            let [key] = plan.keys.as_slice() else {
                return Err(Error::Forbidden);
            };
            let engine = plan.curator.as_ref().ok_or(Error::Forbidden)?;
            tx.execute(
                "INSERT INTO refactors(oid,key,engine) VALUES(?1,?2,?3)",
                params![oid, key, encoded(engine)?],
            )?;
        } else {
            for key in &plan.keys {
                clear_priority(&tx, key)?;
                if let Some(engine) = &plan.curator {
                    set(&tx, &format!("curator.engine.{key}"), engine)?;
                }
            }
        }
        // Never immediately process our own commits or undo the user's Undo.
        if matches!(plan.origin, Origin::Refactor | Origin::Revert) {
            set(&tx, LAST_REFACTOR, &(wall_ms(), oid))?;
        }
        set(&tx, "head", &oid)?;
        for edit in &plan.edits {
            tx.execute(
                "DELETE FROM edits WHERE path=?1 AND content IS ?2 AND resolved_head IS ?3",
                params![edit.path, edit.text, edit.resolved],
            )?;
        }
        tx.execute("DELETE FROM state WHERE key='publication'", [])?;
        tx.commit()?;
        self.1.published(changed);
        self.flush_outcomes();
        Ok(())
    }

    pub fn unacknowledged(&self) -> Result<Vec<(String, Vec<String>)>> {
        let mut query = self.0.prepare(
            "SELECT oid,json_group_array(key) FROM proposals WHERE state='published' AND acknowledged=0 GROUP BY oid
             UNION ALL SELECT oid,json_array(key) FROM refactors WHERE acknowledged=0",
        )?;
        let mut rows = query.query([])?;
        let mut receipts = Vec::new();
        while let Some(row) = rows.next()? {
            let data: String = row.get(1)?;
            receipts.push((row.get(0)?, decoded(&data)?));
        }
        Ok(receipts)
    }

    pub fn acknowledge(&self, oid: &str) -> Result<()> {
        self.0.execute(
            "UPDATE proposals SET acknowledged=1 WHERE oid=?1 AND state='published'",
            [oid],
        )?;
        self.0
            .execute("UPDATE refactors SET acknowledged=1 WHERE oid=?1", [oid])?;
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn older_unchecked_text_is_isolated_without_blocking_the_next_submission() {
    let dir = tempfile::tempdir().unwrap();
    let mut inbox = Inbox::open(&dir.path().join("queue.sqlite")).unwrap();
    let mut old = placeholder(Kind::Lesson);
    old.proposal.resolution = "Inspect /home/old-account/src".into();
    inbox
        .0
        .execute(
            "INSERT INTO proposals(key,submission,created,state) VALUES('prior',?1,0,'queued')",
            [encoded(&old).unwrap()],
        )
        .unwrap();
    let mut good = placeholder(Kind::Correction);
    good.proposal.resolution = "Check the revision before saving".into();
    let (key, _) = inbox.propose(&good, false, false, None).unwrap();
    assert!(
        !inbox
            .list(false, 10, 0, |_| false)
            .unwrap()
            .to_string()
            .contains("old-account")
    );
    let (queued, repaired) = inbox.queued().unwrap();
    assert!(!repaired);
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].key().unwrap(), key);
    assert_eq!(inbox.count().unwrap(), 1);
    let receipt = inbox.list(true, 10, 0, |_| false).unwrap();
    assert_eq!(receipt["receipts"][0]["state"], "rejected");
    assert!(!receipt.to_string().contains("old-account"));
}
