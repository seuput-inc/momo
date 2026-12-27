use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use rusqlite::{Connection, params};
use serde_json::{Value, json};

use super::graph::NEIGHBORHOOD;
use super::terms::{Query, normalized};
use super::{Error, Index, Result, excerpt, limit, markdown, path, validate_document};

const REF_LIFETIME: Duration = Duration::from_secs(5 * 60);
const MAX_REFS: usize = 1_024;

#[derive(Clone)]
struct Section {
    path: String,
    blob: String,
    heading: Option<String>,
    start: usize,
    end: usize,
}

impl Section {
    fn text<'a>(&self, document: &'a str) -> Result<&'a str> {
        document
            .get(self.start..self.end)
            .ok_or(Error::RevisionConflict)
    }
}

pub(super) struct Reference {
    id: String,
    pub(super) expires: Instant,
    binding: String,
    epoch: u64,
    section: Section,
}

struct Candidate {
    section: Section,
    title: String,
    reasons: Vec<&'static str>,
    score: f64,
}

fn neighborhood(db: &Connection, near: Option<&str>) -> Result<HashMap<i64, u8>> {
    let Some(path) = near else {
        return Ok(HashMap::new());
    };
    validate_document(path)?;
    let mut stmt = db.prepare(&format!(
        "{NEIGHBORHOOD} SELECT id, min(depth) FROM neighborhood GROUP BY id"
    ))?;
    Ok(stmt
        .query_map(params![path, 2], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?)
}

fn candidates(
    db: &Connection,
    query: &Query,
    request: &Value,
    window: usize,
) -> Result<Vec<Candidate>> {
    let project = request["project"].as_str();
    let automatic = request["automatic"].as_bool().unwrap_or(false);
    let neighbors = neighborhood(db, request["near"].as_str())?;
    let mut ranks = HashMap::<i64, (f64, bool)>::new();
    // Filter before the window. Ranking alone must not make an incompatible
    // project eligible for reference or automatic recall.
    for (table, expression, cjk) in [
        ("document_fts", &query.primary, false),
        ("document_cjk_fts", &query.cjk, true),
    ] {
        if expression.is_empty() {
            continue;
        }
        let mut stmt = db.prepare(&format!(
            "SELECT {table}.rowid FROM {table}
             CROSS JOIN sections s ON s.id={table}.rowid
             CROSS JOIN documents d ON d.id=s.document_id
             WHERE {table} MATCH ?1 AND d.index_error IS NULL
               AND (?2=0 OR (d.status='active' AND coalesce(d.confidence, 'medium') != 'low'))
               AND ((?3 IS NULL AND ?2=0)
                    OR NOT EXISTS (SELECT 1 FROM scopes WHERE document_id=d.id AND applies_to LIKE 'project/%')
                    OR EXISTS (SELECT 1 FROM scopes WHERE document_id=d.id AND applies_to IN (?3, 'project/' || ?3)))
             ORDER BY rank LIMIT ?4"
        ))?;
        let rows = stmt.query_map(
            params![expression, automatic, project, window as i64],
            |r| r.get::<_, i64>(0),
        )?;
        // Reciprocal rank fusion makes the differently sized token streams
        // comparable without adding raw BM25 values of different scales.
        for (rank, id) in rows.enumerate() {
            let (weight, auxiliary) = ranks.entry(id?).or_default();
            *weight += 61.0 / (61.0 + rank as f64);
            *auxiliary |= cjk;
        }
    }
    if ranks.is_empty() {
        return Ok(vec![]);
    }
    let ids: Vec<_> = ranks.keys().collect();
    let mut stmt = db.prepare(
        "SELECT s.id, d.id, d.path, d.blob_oid, s.heading, s.start_byte, s.end_byte, d.title,
                EXISTS (SELECT 1 FROM scopes WHERE document_id=d.id AND applies_to IN (?2,'project/' || ?2)),
                d.confidence,
                max(0.0, julianday('now') - max(coalesce(julianday(d.updated_at),0),coalesce(julianday(u.last_verified),0))),
                coalesce(u.verified_successes,0), coalesce(u.verified_failures,0),
                instr(lower(s.body), lower(?3)) > 0
         FROM sections s JOIN documents d ON d.id=s.document_id
         LEFT JOIN usage u ON u.document_id=d.id
         WHERE s.id IN (SELECT value FROM json_each(?1))"
    )?;
    let mut rows = stmt.query(params![json!(ids).to_string(), project, query.words[0]])?;
    let mut candidates = Vec::new();
    while let Some(row) = rows.next()? {
        let (rrf, cjk) = ranks[&row.get::<_, i64>(0)?];
        let mut reasons = vec![if cjk { "cjk" } else { "lexical" }];
        let path: String = row.get(2)?;
        let title: String = row.get(7)?;
        let heading: Option<String> = row.get(4)?;
        let normalized_title = normalized(&title);
        let normalized_heading = normalized(heading.as_deref().unwrap_or_default());
        let filename = normalized(markdown::stem(&path));
        let filename_match = query.words.iter().any(|w| filename.contains(w));
        let title_match = query
            .words
            .iter()
            .any(|w| normalized_title.contains(w) || normalized_heading.contains(w));
        let exact: bool = row.get(13)?;
        let scope_match: bool = row.get(8)?;
        let proximity = match neighbors.get(&row.get::<_, i64>(1)?) {
            Some(0 | 1) => 1.0,
            Some(_) => 0.5,
            None => 0.0,
        };
        let confidence = match row.get::<_, Option<String>>(9)?.as_deref() {
            Some("high") => 1.0,
            Some("low") => 0.0,
            _ => 0.5,
        };
        let age_days: f64 = row.get(10)?;
        let successes: f64 = row.get(11)?;
        let failures: f64 = row.get(12)?;
        let usefulness = (successes + 1.0) / (successes + failures + 2.0);
        if title_match {
            reasons.push("title");
        }
        if filename_match {
            reasons.push("filename");
        }
        if exact {
            reasons.push("exact");
        }
        if scope_match {
            reasons.push("project");
        }
        if proximity > 0.0 {
            reasons.push("neighbor");
        }
        if successes > failures {
            reasons.push("verified");
        }
        let lexical = 0.7 * rrf / if query.cjk.is_empty() { 1.0 } else { 2.0 }
            + 0.2 * u8::from(title_match || filename_match) as f64
            + 0.1 * u8::from(exact) as f64;
        let score = 0.40 * lexical
            + 0.20 * u8::from(scope_match) as f64
            + 0.15 * proximity
            + 0.10 * confidence
            + 0.10 / (1.0 + age_days / 180.0)
            + 0.05 * usefulness;
        candidates.push(Candidate {
            section: Section {
                path,
                blob: row.get(3)?,
                heading,
                start: row.get::<_, u32>(5)? as usize,
                end: row.get::<_, u32>(6)? as usize,
            },
            title,
            score,
            reasons,
        });
    }
    candidates.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.section.path.cmp(&b.section.path))
            .then_with(|| a.section.start.cmp(&b.section.start))
    });
    Ok(candidates)
}

impl Index {
    /// Update the existing usefulness and freshness signals only for the
    /// exact version delivered to the turn. A replaced page inherits no pass.
    pub(in crate::home_repo) fn outcome(&self, path: &str, blob: &str, passed: bool) -> Result<()> {
        if self.current(path)?.1 != blob {
            return Err(Error::RevisionConflict);
        }
        let count = self.db.execute(
            "INSERT INTO usage(document_id,verified_successes,verified_failures,last_use,last_verified)
             SELECT id,?3,1-?3,datetime('now'),CASE WHEN ?3 THEN datetime('now') END
             FROM documents WHERE path=?1 AND blob_oid=?2 AND status='active' AND index_error IS NULL
             ON CONFLICT(document_id) DO UPDATE SET
               verified_successes=usage.verified_successes+excluded.verified_successes,
               verified_failures=usage.verified_failures+excluded.verified_failures,
               last_use=excluded.last_use,
               last_verified=coalesce(excluded.last_verified, usage.last_verified)",
            params![path,blob,passed],
        )?;
        if count == 1 {
            Ok(())
        } else {
            Err(Error::RevisionConflict)
        }
    }

    fn issue(&self, section: Section, binding: &str, epoch: u64) -> Result<String> {
        let mut nonce = [0; 16];
        momo_base::sys::random(&mut nonce)?;
        let id = momo_base::hex(&nonce);
        let mut refs = self.references.borrow_mut();
        let now = Instant::now();
        while refs.len() >= MAX_REFS || refs.front().is_some_and(|r| now >= r.expires) {
            refs.pop_front();
        }
        refs.push_back(Reference {
            id: id.clone(),
            expires: now + REF_LIFETIME,
            binding: binding.into(),
            epoch,
            section,
        });
        Ok(id)
    }

    pub(super) fn search(&self, request: &Value, binding: &str, epoch: u64) -> Result<Value> {
        let text = request["query"].as_str().ok_or(Error::InvalidPath)?;
        if text.len() > 2048 {
            return Err(Error::TooLarge);
        }
        let query = Query::new(text);
        let limit = limit(request, 5, 50);
        let mut hits = Vec::new();
        let mut seen = HashSet::new();
        for candidate in candidates(&self.db, &query, request, (limit * 4).max(64))? {
            let section = candidate.section;
            if !seen.insert(section.path.clone()) {
                continue;
            }
            let Ok((text, blob)) = self.current(&section.path) else {
                continue;
            };
            if blob != section.blob {
                continue;
            }
            let body = section.text(&text)?;
            let lower = body.to_lowercase();
            let at = query
                .words
                .iter()
                .find_map(|word| lower.find(word))
                .unwrap_or(0)
                .min(body.len());
            let mut hit = json!({
                "path":section.path, "title":candidate.title, "excerpt":excerpt(body, at),
                "revision":section.blob, "reason":candidate.reasons,
            });
            if let Some(heading) = &section.heading {
                hit["heading"] = json!(heading);
            }
            hit["ref"] = Value::String(self.issue(section, binding, epoch)?);
            hits.push(hit);
            if hits.len() >= limit {
                break;
            }
        }
        Ok(json!({"op":"search","hasHits":!hits.is_empty(),"hits":hits}))
    }

    fn named_section(&self, path: &str, heading: Option<&str>) -> Result<Section> {
        let mut stmt = self.db.prepare(
            "SELECT d.blob_oid, s.heading, s.start_byte, s.end_byte FROM sections s
             JOIN documents d ON s.document_id=d.id
             WHERE d.path=? AND d.index_error IS NULL ORDER BY s.ordinal",
        )?;
        let mut rows = stmt.query([path])?;
        let mut found = None;
        let name = heading.map(normalized);
        while let Some(row) = rows.next()? {
            let title: Option<String> = row.get(1)?;
            if let Some(name) = &name
                && !title
                    .as_ref()
                    .is_some_and(|h| markdown::anchors(h).contains(name))
            {
                continue;
            }
            if found.is_some() {
                return Err(Error::RevisionConflict);
            }
            found = Some(Section {
                path: path.into(),
                blob: row.get(0)?,
                heading: title,
                start: row.get::<_, u32>(2)? as usize,
                end: row.get::<_, u32>(3)? as usize,
            });
            if name.is_none() {
                break;
            }
        }
        found.ok_or(Error::InvalidPath)
    }

    pub(in crate::home_repo) fn linked_section(
        &self,
        path: &str,
        blob: &str,
        heading: Option<&str>,
        binding: &str,
        epoch: u64,
    ) -> Result<String> {
        let section = self.named_section(path, heading)?;
        if section.blob != blob || self.current(path)?.1 != blob {
            return Err(Error::RevisionConflict);
        }
        self.issue(section, binding, epoch)
    }

    pub(super) fn section(&self, request: &Value, binding: &str, epoch: u64) -> Result<Value> {
        let section = if let Some(id) = request.get("ref") {
            let id = id.as_str().ok_or(Error::Forbidden)?;
            self.references
                .borrow()
                .iter()
                .find(|r| {
                    r.id == id
                        && r.binding == binding
                        && r.epoch == epoch
                        && Instant::now() < r.expires
                })
                .map(|r| r.section.clone())
                .ok_or(Error::Forbidden)?
        } else {
            let path = path(request)?;
            let heading = request["heading"].as_str().ok_or(Error::InvalidPath)?;
            self.named_section(path, Some(heading))?
        };
        let (text, blob) = self.current(&section.path)?;
        if blob != section.blob {
            return Err(Error::RevisionConflict);
        }
        let mut result =
            json!({"op":"section","path":section.path,"blob":blob,"text":section.text(&text)?});
        if let Some(heading) = section.heading {
            result["heading"] = Value::String(heading);
        }
        Ok(result)
    }
}
