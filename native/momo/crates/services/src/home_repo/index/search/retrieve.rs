//! Form a bounded section pool before applying the document-level signals.
//! FTS5's ORDER BY rank computes and sorts the rank of *every* hit even with
//! a small LIMIT. On a frequent term, reserve a separate pass for headings
//! and metadata so late exact matches still compete with early body hits.
use std::collections::HashMap;

use rusqlite::{Connection, params};
use serde_json::Value;

use super::{Error, Query, Result, markdown, select};

#[derive(Default)]
pub(super) struct Evidence {
    pub primary: f64,
    pub cjk: f64,
    pub typo: bool,
}

#[derive(Clone, Copy)]
enum Stream {
    Primary,
    Prefix,
    Cjk,
}

struct Pool<'a> {
    db: &'a Connection,
    project: Option<&'a str>,
    automatic: bool,
    folders: Option<String>,
    window: usize,
    saturated: bool,
    ranks: HashMap<i64, Evidence>,
}

// Apply the project and trust gates before *every* candidate limit, including
// metadata, approximate spelling and one-hop expansion. The project filter
// also admits unscoped documents.
const ELIGIBLE: &str = "
    d.index_error IS NULL
    AND (?2=0 OR (d.status='active' AND coalesce(d.confidence, 'medium') != 'low'))
    AND ((?3 IS NULL AND ?2=0)
         OR NOT EXISTS (SELECT 1 FROM scopes WHERE document_id=d.id AND applies_to LIKE 'project/%')
         OR EXISTS (SELECT 1 FROM scopes WHERE document_id=d.id AND applies_to IN (?3, 'project/' || ?3)))
    AND (?4 IS NULL OR substr(d.path,1,instr(d.path,'/')-1) IN (SELECT value FROM json_each(?4)))";

impl Pool<'_> {
    fn collect(&mut self, stream: Stream, expression: &str, weight: f64) -> Result<()> {
        if expression.is_empty() {
            return Ok(());
        }
        let (table, columns, score) = match stream {
            Stream::Primary => ("document_fts", "{title title_parts path_search}", "rank"),
            // Completion fills a sparse result set. Avoid computing global
            // phrase frequencies for all the possible suffixes.
            Stream::Prefix => ("document_fts", "{title title_parts path_search}", "0.0"),
            Stream::Cjk => ("document_cjk_fts", "{title path_search}", "rank"),
        };
        let from = format!(
            "FROM {table}
             CROSS JOIN sections s ON s.id={table}.rowid
             CROSS JOIN documents d ON d.id=s.document_id
             WHERE {table} MATCH ?1 AND {ELIGIBLE} LIMIT (?5 + 1)"
        );
        let mut stmt = select(self.db, &format!("SELECT {table}.rowid, {score} {from}"))?;
        let scan = self.window * 3;
        let mut rows = stmt
            .query_map(
                params![
                    expression,
                    self.automatic,
                    self.project,
                    self.folders,
                    scan as i64
                ],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)?)),
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let saturated = rows.len() > self.window;
        rows.sort_unstable_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
        // Reciprocal ranks keep the differently sized token streams comparable.
        // Equal BM25 values must not manufacture a document-ID preference.
        let mut last = None;
        let mut rank = 0;
        for (i, (id, score)) in rows.into_iter().take(self.window).enumerate() {
            if last != Some(score) {
                last = Some(score);
                rank = i;
            }
            self.record(stream, id, weight * 61.0 / (61.0 + rank as f64));
        }
        if saturated {
            self.saturated = true;
            let labels = format!("{columns} : ({expression})");
            let mut meta = select(self.db, &format!("SELECT {table}.rowid {from}"))?;
            let ids = meta.query_map(
                params![
                    labels,
                    self.automatic,
                    self.project,
                    self.folders,
                    self.window as i64
                ],
                |r| r.get::<_, i64>(0),
            )?;
            for id in ids {
                self.record(stream, id?, weight);
            }
        }
        Ok(())
    }

    // Even the metadata window can fill up with partial title matches.
    // Seek the exact title, filename or alias in the name index and give
    // project-specific documents a chance against a common global term.
    fn priority(&mut self, query: &Query) -> Result<()> {
        let mut exact = select(
            self.db,
            &format!(
                "SELECT s.id FROM aliases a
             CROSS JOIN sections s ON s.document_id=a.document_id AND s.ordinal=0
             CROSS JOIN documents d ON d.id=a.document_id
             WHERE a.alias=?1 AND {ELIGIBLE} LIMIT 20"
            ),
        )?;
        let name = markdown::name_key(&query.literal);
        for id in exact.query_map(
            params![name, self.automatic, self.project, self.folders],
            |r| r.get(0),
        )? {
            self.record(Stream::Primary, id?, 1.15);
        }
        if let Some(project) = self.project {
            let mut scoped = select(
                self.db,
                &format!(
                    "SELECT s.id FROM scopes p
                 CROSS JOIN documents d ON d.id=p.document_id
                 CROSS JOIN sections s ON s.document_id=d.id
                 CROSS JOIN document_fts ON document_fts.rowid=s.id
                 WHERE p.applies_to IN (?3,'project/' || ?3)
                   AND document_fts MATCH ?1 AND {ELIGIBLE} LIMIT 20"
                ),
            )?;
            for id in scoped.query_map(
                params![query.primary, self.automatic, project, self.folders],
                |r| r.get(0),
            )? {
                self.record(Stream::Primary, id?, 1.0);
            }
        }
        Ok(())
    }

    fn record(&mut self, stream: Stream, id: i64, score: f64) {
        let rank = self.ranks.entry(id).or_default();
        let value = match stream {
            Stream::Primary | Stream::Prefix => &mut rank.primary,
            Stream::Cjk => &mut rank.cjk,
        };
        *value = value.max(score);
    }
}

pub(super) fn lexical(
    db: &Connection,
    query: &Query,
    request: &Value,
    limit: usize,
) -> Result<HashMap<i64, Evidence>> {
    let automatic = request["automatic"] == true;
    // Let the caller narrow the automatic pool before any LIMIT. This
    // cannot relax project, status or confidence checks. The lane still
    // checks the folder on the final hit before rendering it.
    let folders = if automatic && let Some(names) = request["folders"].as_array() {
        if names.len() > 16
            || names
                .iter()
                .any(|v| v.as_str().is_none_or(|s| s.is_empty() || s.len() > 64))
        {
            return Err(Error::InvalidPath);
        }
        Some(request["folders"].to_string())
    } else {
        None
    };
    let mut pool = Pool {
        db,
        automatic,
        folders,
        project: request["project"].as_str(),
        window: (limit * 3).max(20),
        saturated: false,
        ranks: HashMap::new(),
    };
    if let Some(identifier) = &query.identifier {
        // Prefer the original identifier. Its split phrase has a much
        // larger posting list when a component is a common code word.
        pool.collect(Stream::Primary, identifier, 1.15)?;
    } else if let Some(all) = &query.all {
        pool.collect(Stream::Primary, all, 1.4)?;
    }
    if pool.ranks.is_empty() || (query.all.is_some() && pool.ranks.len() < limit) {
        pool.collect(Stream::Primary, &query.primary, 1.0)?;
    }
    pool.collect(Stream::Cjk, &query.cjk, 1.0)?;
    if pool.ranks.len() < limit
        && let Some(prefix) = &query.prefix
    {
        pool.collect(Stream::Prefix, prefix, 0.8)?;
    }
    if pool.saturated {
        pool.priority(query)?;
    }
    if pool.ranks.is_empty()
        && !pool.automatic
        && let [word] = query.words.as_slice()
        && (5..=48).contains(&word.len())
        && word.bytes().all(|b| b.is_ascii_alphabetic())
    {
        let corrections = spellings(db, word)?;
        pool.collect(Stream::Primary, &corrections, 0.65)?;
        for rank in pool.ranks.values_mut() {
            rank.typo = true;
        }
    }
    Ok(pool.ranks)
}

// FTS5 supplies the local vocabulary. Bound the seek and edit test, and
// never turn an approximate spelling into an automatic prompt injection.
fn spellings(db: &Connection, word: &str) -> Result<String> {
    let prefix = &word[..2];
    let mut stmt = select(
        db,
        "SELECT term FROM vocabulary WHERE term >= ?1 AND term < ?2 LIMIT 96",
    )?;
    let mut terms = stmt.query(params![prefix, format!("{prefix}{{")])?;
    let mut alternatives = Vec::new();
    while alternatives.len() < 4
        && let Some(row) = terms.next()?
    {
        let term = row.get_ref(0)?.as_str().unwrap_or_default();
        if term.bytes().all(|b| b.is_ascii_alphabetic())
            && one_edit(term.as_bytes(), word.as_bytes())
        {
            alternatives.push(format!("\"{term}\""));
        }
    }
    Ok(alternatives.join(" OR "))
}

fn one_edit(a: &[u8], b: &[u8]) -> bool {
    if a.len().abs_diff(b.len()) > 1 {
        return false;
    }
    let common = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let (a, b) = (&a[common..], &b[common..]);
    match a.len().cmp(&b.len()) {
        std::cmp::Ordering::Greater => &a[1..] == b,
        std::cmp::Ordering::Less => a == &b[1..],
        std::cmp::Ordering::Equal => {
            !a.is_empty() && a[1..] == b[1..]
                || a.len() >= 2 && a[0] == b[1] && a[1] == b[0] && a[2..] == b[2..]
        }
    }
}

/// A reciprocal wiki reference or independent recommendations from multiple
/// top hits are stronger than incidental links in a single document. Expand
/// once from already revalidated sources and keep direct matches first.
pub(super) fn related(
    db: &Connection,
    documents: &[i64],
    project: Option<&str>,
) -> Result<HashMap<i64, Evidence>> {
    let mut stmt = select(
        db,
        &format!(
            "WITH votes AS (
            SELECT DISTINCT source_document AS src, target_document AS dst
            FROM edges WHERE source_document IN (SELECT value FROM json_each(?1))
                AND kind='wiki' AND target_document IS NOT NULL AND source_document!=target_document
            LIMIT 128
         )
         SELECT s.id FROM votes v
         JOIN documents d ON d.id=v.dst
         JOIN sections s ON s.document_id=d.id AND s.ordinal=0
         WHERE {ELIGIBLE} AND d.id NOT IN (SELECT value FROM json_each(?1))
         GROUP BY v.dst
         HAVING count(*)>1 OR max(EXISTS (
             SELECT 1 FROM edges r WHERE r.source_document=v.dst
                 AND r.target_document=v.src AND r.kind='wiki'
         ))
         ORDER BY count(*) DESC, d.path LIMIT 12"
        ),
    )?;
    let ids = serde_json::to_string(documents).expect("document ids");
    Ok(stmt
        .query_map(params![ids, true, project, rusqlite::types::Null], |r| {
            Ok((r.get(0)?, Evidence::default()))
        })?
        .collect::<rusqlite::Result<_>>()?)
}
