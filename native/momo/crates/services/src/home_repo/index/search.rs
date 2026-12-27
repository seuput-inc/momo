mod retrieve;

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use rusqlite::{Connection, params};
use serde_json::{Value, json};

use super::graph::NEIGHBORHOOD;
use super::terms::{Query, normalized};
use super::{
    Error, Index, Result, excerpt, firewall, limit, markdown, path, select, validate_document,
};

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
    document: i64,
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
    let mut stmt = select(
        db,
        &format!("{NEIGHBORHOOD} SELECT id, min(depth) FROM neighborhood GROUP BY id"),
    )?;
    Ok(stmt
        .query_map(params![path, 2], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?)
}

fn label(value: &str, query: &Query) -> f64 {
    if value.is_empty() {
        return 0.0;
    }
    if value == query.literal {
        1.0
    } else if value.starts_with(&query.literal) {
        0.85
    } else if value.contains(&query.literal) {
        0.65
    } else {
        let covered = query.words.iter().filter(|w| value.contains(*w)).count();
        0.55 * covered as f64 / query.words.len() as f64
    }
}

// The 95% Wilson lower bound penalizes small samples. Use only the latest
// 32 outcomes for this blob, and let old evidence fade even without a new
// observation. A single pass is much weaker evidence than ten out of ten.
fn wilson(passes: u32, attempts: u32) -> f64 {
    if attempts == 0 {
        return 0.0;
    }
    let n = f64::from(attempts);
    let p = f64::from(passes) / n;
    let z = 1.96;
    (p + z * z / (2.0 * n) - z * ((p * (1.0 - p) + z * z / (4.0 * n)) / n).sqrt())
        / (1.0 + z * z / n)
}

fn candidates(
    db: &Connection,
    query: &Query,
    project: Option<&str>,
    neighbors: &HashMap<i64, u8>,
    ranks: HashMap<i64, retrieve::Evidence>,
) -> Result<Vec<Candidate>> {
    if ranks.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<_> = ranks.keys().copied().collect();
    let mut stmt = select(db,
        "SELECT s.id, d.id, d.path, d.blob_oid, s.heading, s.start_byte, s.end_byte, d.title,
                EXISTS (SELECT 1 FROM scopes WHERE document_id=d.id AND applies_to IN (?2,'project/' || ?2)),
                d.confidence,
                max(0.0, julianday('now') - max(coalesce(julianday(d.updated_at),0),coalesce(julianday(u.last_verified),0))),
                coalesce(min(32, u.verified_successes + u.verified_failures),0), coalesce(u.recent,0),
                instr(lower(s.body), lower(?3)) > 0,
                (SELECT group_concat(substr(alias,6),char(31)) FROM aliases
                 WHERE document_id=d.id AND alias GLOB 'name:*'),
                (SELECT group_concat(tag,char(31)) FROM tags WHERE document_id=d.id),
                (SELECT group_concat(applies_to,char(31)) FROM scopes WHERE document_id=d.id),
                (SELECT count(*) FROM (
                    SELECT DISTINCT source_document FROM edges
                    WHERE target_document=d.id AND source_document!=d.id AND kind='wiki' LIMIT 32
                )),
                max(0.0,julianday('now')-coalesce(julianday(u.last_use),0))
         FROM sections s JOIN documents d ON d.id=s.document_id
         LEFT JOIN usage u ON u.document_id=d.id
         WHERE s.id IN (SELECT value FROM json_each(?1))"
    )?;
    let ids = serde_json::to_string(&ids).expect("section ids");
    let mut rows = stmt.query(params![ids, project, query.literal])?;
    let mut candidates = Vec::with_capacity(ranks.len());
    while let Some(row) = rows.next()? {
        let evidence = &ranks[&row.get::<_, i64>(0)?];
        let document = row.get(1)?;
        let path: String = row.get(2)?;
        let title: String = row.get(7)?;
        let heading: Option<String> = row.get(4)?;
        let normalized_title = normalized(&title);
        let filename = normalized(markdown::stem(&path));
        let title_match = label(&normalized_title, query).max(label(
            &normalized(heading.as_deref().unwrap_or_default()),
            query,
        ));
        let filename_match = label(&filename, query);
        // The file firewall disallows this separator in every decoded value.
        // The name lookup also stores the title and file stem.
        let alias_match = row
            .get::<_, Option<String>>(14)?
            .as_deref()
            .unwrap_or_default()
            .split('\u{1f}')
            .filter(|s| *s != normalized_title && *s != filename)
            .map(|s| label(s, query))
            .fold(0.0, f64::max);
        let metadata = |column| -> rusqlite::Result<f64> {
            let values = row.get::<_, Option<String>>(column)?;
            Ok(values
                .as_deref()
                .unwrap_or_default()
                .split('\u{1f}')
                .map(|s| {
                    let term = normalized(s);
                    let value = term.split_once(':').map_or(term.as_str(), |(_, v)| v);
                    let mut score = label(&term, query).max(label(value, query));
                    if term.starts_with("file:")
                        && let Some((_, file)) = value.rsplit_once('/')
                    {
                        score = score.max(label(file, query));
                    }
                    score
                })
                .fold(0.0, f64::max))
        };
        let tag_match = metadata(15)?;
        let scope_match = metadata(16)?;
        let exact: bool = row.get(13)?;
        let same_project: bool = row.get(8)?;
        let proximity = match neighbors.get(&document) {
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
        let attempts: u32 = row.get(11)?;
        let passes = row.get::<_, u32>(12)?.count_ones();
        let degree: f64 = row.get(17)?;
        let since_use: f64 = row.get(18)?;
        let related = evidence.primary == 0.0 && evidence.cjk == 0.0;
        let mut reasons = Vec::with_capacity(6);
        if !related {
            reasons.push(if evidence.cjk > 0.0 { "cjk" } else { "lexical" });
        }
        for (applies, reason) in [
            (evidence.typo, "spelling"),
            (title_match > 0.0, "title"),
            (filename_match > 0.0, "filename"),
            (alias_match >= 0.85, "alias"),
            (tag_match >= 0.85, "tag"),
            (scope_match >= 0.85, "scope"),
            (exact, "exact"),
            (same_project, "project"),
            (related || proximity > 0.0, "neighbor"),
            (degree >= 2.0, "hub"),
            (passes * 2 > attempts, "verified"),
        ] {
            if applies {
                reasons.push(reason);
            }
        }
        let lexical =
            evidence.primary.max(evidence.cjk) + 0.20 * evidence.primary.min(evidence.cjk);
        let field = (0.35 * title_match)
            .max(0.34 * alias_match)
            .max(0.30 * tag_match)
            .max(0.29 * scope_match)
            .max(0.24 * filename_match);
        let score = 0.25 * lexical
            + field
            + 0.07 * f64::from(exact)
            + 0.18 * f64::from(same_project)
            + 0.14 * proximity
            + 0.08 * confidence
            + 0.06 / (1.0 + age_days / 180.0)
            + 0.12 * wilson(passes, attempts) / (1.0 + since_use / 90.0)
            + 0.07 * degree.ln_1p() / 33.0_f64.ln();
        candidates.push(Candidate {
            document,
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
        let count = self.db.prepare_cached(
            "INSERT INTO usage(document_id,verified_successes,verified_failures,recent,last_use,last_verified)
             SELECT id,?3,1-?3,?3,datetime('now'),CASE WHEN ?3 THEN datetime('now') END
             FROM documents WHERE path=?1 AND blob_oid=?2 AND status='active' AND index_error IS NULL
             ON CONFLICT(document_id) DO UPDATE SET
               verified_successes=usage.verified_successes+excluded.verified_successes,
               verified_failures=usage.verified_failures+excluded.verified_failures,
               recent=((usage.recent << 1) | excluded.recent) & 4294967295,
               last_use=excluded.last_use,
               last_verified=coalesce(excluded.last_verified, usage.last_verified)",
        )?.execute(params![path,blob,passed])?;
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
        let project = request["project"].as_str();
        let neighbors = neighborhood(&self.db, request["near"].as_str())?;
        let ranks = retrieve::lexical(&self.db, &query, request, limit)?;
        let mut hits = Vec::with_capacity(limit);
        let mut seen = HashSet::new();
        let mut seeds = Vec::new();
        for candidate in candidates(&self.db, &query, project, &neighbors, ranks)? {
            if !seen.insert(candidate.document) {
                continue;
            }
            let document = candidate.document;
            if let Some(hit) = self.hit(candidate, &query, binding, epoch)? {
                seeds.push(document);
                hits.push(hit);
                if hits.len() == limit {
                    break;
                }
            }
        }
        // Linked-only results are a manual discovery aid. They do not qualify
        // a document for automatic injection into someone else's context.
        if request["automatic"] != true && !hits.is_empty() && hits.len() < limit.min(3) {
            let linked = retrieve::related(&self.db, &seeds, project)?;
            for candidate in candidates(&self.db, &query, project, &neighbors, linked)? {
                if let Some(hit) = self.hit(candidate, &query, binding, epoch)? {
                    hits.push(hit);
                    if hits.len() == limit {
                        break;
                    }
                }
            }
        }
        let mut page = json!({"op":"search","hasHits":!hits.is_empty()});
        page["hits"] = Value::Array(hits);
        Ok(page)
    }

    fn hit(
        &self,
        candidate: Candidate,
        query: &Query,
        binding: &str,
        epoch: u64,
    ) -> Result<Option<Value>> {
        let section = candidate.section;
        // The binding holds the index lock. Compare the selected row's
        // blob directly with the freshly admitted file before issuing a ref.
        let Ok(text) = self.read(&section.path) else {
            return Ok(None);
        };
        if firewall::blob(text.as_bytes()) != section.blob {
            return Ok(None);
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
        Ok(Some(hit))
    }

    fn named_section(&self, path: &str, heading: Option<&str>) -> Result<Section> {
        let mut stmt = select(
            &self.db,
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
