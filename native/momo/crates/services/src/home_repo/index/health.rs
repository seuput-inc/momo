//! Health is a read-only view of the local projection. Never read a checkout
//! or send a sample of a broken link's raw text to another device.
use std::collections::{HashMap, HashSet};

use momo_base::sha256_hex;
use serde_json::{Value, json};

use super::{Error, Index, Result, firewall, markdown, terms::normalized};
use crate::home_repo::curator::REFACTOR_LIMIT;

mod duplicates;
mod mentions;
#[cfg(test)]
mod tests;

const SAMPLES: usize = 5;
const STALE_DAYS: i64 = 180;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::home_repo) enum RepairKind {
    Duplicate,
    Similar,
    Superseded,
    Link,
}

#[derive(Debug, PartialEq, Eq)]
pub(in crate::home_repo) struct Repair {
    pub source: String,
    pub target: String,
    pub kind: RepairKind,
}

struct Page {
    id: i64,
    path: String,
    scope: String,
    writable: bool,
    stale: bool,
    verified: i64,
    orphan: bool,
    successor: Option<i64>,
    has_successor: bool,
    has_predecessor: bool,
}

impl Page {
    fn folder(&self) -> &str {
        self.path.rsplit_once('/').map_or("", |(dir, _)| dir)
    }

    fn compatible(&self, other: &Page) -> bool {
        self.id != other.id
            && self.writable
            && other.writable
            && self.scope == other.scope
            && self.folder() == other.folder()
    }

    fn independent(&self) -> bool {
        self.writable && !self.has_successor && !self.has_predecessor
    }
}

/// Each affected path occurs once. Finishing an owner's explicit replacement
/// comes first, then identical copies, optional semantic matches and mentions.
#[derive(Default)]
struct Batch(Vec<Repair>);

impl Batch {
    fn full(&self) -> bool {
        self.0.len() == REFACTOR_LIMIT
    }

    fn available(&self, doc: &Page) -> bool {
        !self
            .0
            .iter()
            .any(|pair| pair.source == doc.path || pair.target == doc.path)
    }

    fn add(&mut self, source: &Page, target: &Page, kind: RepairKind) {
        if !self.full()
            && source.compatible(target)
            && self.available(source)
            && self.available(target)
            && firewall::display_path(&source.path) == source.path
            && firewall::display_path(&target.path) == target.path
        {
            self.0.push(Repair {
                source: source.path.clone(),
                target: target.path.clone(),
                kind,
            });
        }
    }
}

impl Index {
    /// Recorded by the local verifier, independently of a health read. An
    /// edit discards its predecessor's signal alongside the usage counters.
    pub(in crate::home_repo) fn record_code_drift(
        &self,
        path: &str,
        changed: bool,
    ) -> Result<bool> {
        if self.root.is_none() {
            return Err(Error::IndexRebuilding);
        }
        let affected = if changed {
            self.db.execute(
                "INSERT INTO code_drift(document_id,blob_oid)
                 SELECT id,blob_oid FROM documents WHERE path=? AND status='active' AND index_error IS NULL
                 ON CONFLICT(document_id) DO UPDATE SET blob_oid=excluded.blob_oid
                 WHERE code_drift.blob_oid!=excluded.blob_oid",
                [path],
            )?
        } else {
            self.db.execute(
                "DELETE FROM code_drift WHERE document_id=(SELECT id FROM documents WHERE path=?)",
                [path],
            )?
        };
        Ok(affected != 0)
    }

    fn pages(&self, now_ms: u64) -> Result<Vec<Page>> {
        if self.root.is_none() {
            return Err(Error::IndexRebuilding);
        }
        // Normalize both directions of a replacement, including a missing
        // or ambiguous successor. Don't guess a winner from competing claims.
        let mut successors = HashMap::<i64, HashSet<Option<i64>>>::new();
        let mut has_predecessor = HashSet::new();
        let mut stmt = self.db.prepare(
            "SELECT source_document,target_document FROM edges WHERE kind='superseded_by'
             UNION ALL
             SELECT target_document,source_document FROM edges WHERE kind='supersedes'",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let old: Option<i64> = row.get(0)?;
            let new: Option<i64> = row.get(1)?;
            has_predecessor.extend(new);
            if let Some(id) = old {
                successors.entry(id).or_default().insert(new);
            }
        }

        // An unknown date is not evidence of age. A failed verification on
        // this exact blob or known code drift takes precedence over its age.
        let cutoff = (now_ms / 1000) as i64 - STALE_DAYS * 86400;
        let mut stmt = self.db.prepare(
            "SELECT d.id, d.path, d.pinned,
                    (SELECT json_group_array(applies_to ORDER BY applies_to) FROM scopes WHERE document_id=d.id),
                    NOT EXISTS (SELECT 1 FROM edges WHERE source_document=d.id AND target_document IS NOT d.id)
                    AND NOT EXISTS (SELECT 1 FROM edges WHERE target_document=d.id AND source_document!=d.id),
                    max(coalesce(unixepoch(d.updated_at),0),coalesce(unixepoch(u.last_verified),0)),
                    c.document_id IS NOT NULL OR
                      (coalesce(u.verified_failures,0)>0 AND (u.last_verified IS NULL OR coalesce(u.last_use>u.last_verified,0)))
             FROM documents d LEFT JOIN usage u ON u.document_id=d.id
             LEFT JOIN code_drift c ON c.document_id=d.id AND c.blob_oid=d.blob_oid
             WHERE d.status='active' AND d.index_error IS NULL
               AND lower(d.path) NOT IN ('index.md','readme.md','agents.md','.gitignore')
             ORDER BY d.path",
        )?;
        let mut pages = Vec::new();
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let id = row.get(0)?;
            let path: String = row.get(1)?;
            let verified: i64 = row.get(5)?;
            let successor = successors.get(&id);
            let name = path.rsplit('/').next().unwrap_or_default();
            let writable = !row.get::<_, bool>(2)?
                && !["AGENTS.md", "README.md", "index.md"]
                    .iter()
                    .any(|s| name.eq_ignore_ascii_case(s))
                && !path.starts_with("skills/")
                && !path.starts_with("archive/");
            pages.push(Page {
                id,
                scope: sha256_hex(row.get::<_, String>(3)?.as_bytes()),
                path,
                writable,
                verified,
                orphan: row.get(4)?,
                stale: successor.is_some()
                    || (verified > 0 && verified <= cutoff)
                    || row.get::<_, bool>(6)?,
                successor: successor
                    .filter(|set| set.len() == 1)
                    .and_then(|set| set.iter().copied().next().flatten()),
                has_successor: successor.is_some(),
                has_predecessor: has_predecessor.contains(&id),
            });
        }
        Ok(pages)
    }

    fn broken_wiki(&self) -> Result<(u64, Vec<String>)> {
        let mut stmt = self.db.prepare(
            "SELECT d.path,t.id,e.target_heading,count(*) FROM edges e
             JOIN documents d ON e.source_document=d.id
             LEFT JOIN documents t ON e.target_document=t.id AND t.index_error IS NULL
             WHERE e.kind='wiki' AND d.index_error IS NULL
               AND (t.id IS NULL OR e.target_heading IS NOT NULL)
             GROUP BY d.id,t.id,e.target_heading",
        )?;
        let mut rows = stmt.query([])?;
        let mut total = 0;
        let mut headings = HashMap::new();
        let mut counts = HashMap::<String, u64>::new();
        while let Some(row) = rows.next()? {
            if let Some(id) = row.get::<_, Option<i64>>(1)?
                && self.has_heading(id, &row.get::<_, String>(2)?, &mut headings)?
            {
                continue;
            }
            let count = row.get::<_, i64>(3)? as u64;
            total += count;
            *counts.entry(row.get(0)?).or_default() += count;
        }
        let mut paths = counts.into_iter().collect::<Vec<_>>();
        paths.sort_unstable_by(|(a, n), (b, m)| m.cmp(n).then_with(|| a.cmp(b)));
        Ok((
            total,
            paths
                .into_iter()
                .take(SAMPLES)
                .map(|(path, _)| firewall::display_path(&path).to_owned())
                .collect(),
        ))
    }

    pub(in crate::home_repo) fn health(
        &self,
        now_ms: u64,
        quarantined: u64,
        pending: u64,
    ) -> Result<Value> {
        let pages = self.pages(now_ms)?;
        let (broken, sources) = self.broken_wiki()?;
        let pairs = self.duplicates(&pages, None)?;
        let summarize = |test: fn(&Page) -> bool| {
            let iter = pages.iter().filter(|p| test(p));
            (
                iter.clone().count() as u64,
                iter.take(SAMPLES)
                    .map(|page| firewall::display_path(&page.path))
                    .collect::<Vec<_>>(),
            )
        };
        let (orphans, unlinked) = summarize(|p| p.orphan);
        let (stale, outdated) = summarize(|p| p.stale);
        // Percentage of pages relative to pages plus outstanding findings.
        // Larger repositories don't lose a fixed score for every issue.
        let findings = orphans + stale + broken + pairs.total + quarantined + pending;
        let count = pages.len() as u64;
        let score = (100 * count).checked_div(count + findings).unwrap_or(100);
        Ok(json!({
            "op":"health", "score":score, "orphans":orphans, "brokenLinks":broken,
            "staleDocs":stale, "duplicateCandidates":pairs.total, "quarantined":quarantined,
            "pending":pending, "samples":{
                "orphans":unlinked, "brokenLinks":sources, "staleDocs":outdated,
                "duplicateCandidates":pairs.samples
            }
        }))
    }

    pub(in crate::home_repo) fn repairs(
        &self,
        now_ms: u64,
        include_similar: bool,
    ) -> Result<Vec<Repair>> {
        let pages = self.pages(now_ms)?;
        let by_id: HashMap<_, _> = pages.iter().map(|p| (p.id, p)).collect();
        let mut batch = Batch::default();
        for old in &pages {
            if !old.has_predecessor
                && let Some(new) = old.successor.and_then(|id| by_id.get(&id))
                && !new.has_successor
            {
                batch.add(old, new, RepairKind::Superseded);
            }
        }
        if !batch.full() {
            self.duplicates(&pages, Some((&mut batch, include_similar)))?;
        }
        if !batch.full() {
            self.mentions(&pages, &by_id, &mut batch)?;
        }
        Ok(batch.0)
    }
}
