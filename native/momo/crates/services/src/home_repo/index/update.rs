use std::collections::BTreeSet;
use std::path::Path;

use icu_normalizer::ComposingNormalizerBorrowed;
use rusqlite::{Connection, OptionalExtension, params};

use super::markdown::{self, name_key, path_key};
use super::terms::{cjk_terms, parts};
use super::{Error, Index, Result, excerpt, firewall};

impl Index {
    pub(in crate::home_repo) fn reconcile(
        &mut self,
        root: &Path,
        head: Option<&str>,
    ) -> Result<u64> {
        self.refresh(root, head, None, false)
    }

    pub(in crate::home_repo) fn rebuild(&mut self, root: &Path, head: Option<&str>) -> Result<u64> {
        self.refresh(root, head, None, true)
    }

    pub(in crate::home_repo) fn update(
        &mut self,
        root: &Path,
        head: Option<&str>,
        paths: &[String],
    ) -> Result<u64> {
        self.refresh(root, head, Some(paths), false)
    }

    fn refresh(
        &mut self,
        root: &Path,
        head: Option<&str>,
        paths: Option<&[String]>,
        rebuild: bool,
    ) -> Result<u64> {
        // The transaction can roll back after a firewall or disk error. Never
        // serve an unverified tree in the meantime. The next refresh will
        // reconcile the complete working tree, even if it was a one-path save.
        let incremental = self.root.take().as_deref() == Some(root) && !rebuild;
        let tx = self.db.transaction()?;
        let (generation, previous): (i64, Option<String>) = tx.query_row(
            "SELECT generation, git_head FROM index_state WHERE id=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let mut changed = rebuild || generation == 0 || previous.as_deref() != head;
        if rebuild {
            tx.execute_batch(
                "DELETE FROM document_fts;
                 DELETE FROM document_cjk_fts;
                 DELETE FROM documents;",
            )?;
        }
        let paths: BTreeSet<String> = if let Some(paths) = paths.filter(|_| incremental) {
            paths.iter().cloned().collect()
        } else {
            // Include old paths too, so that an unobserved deletion or rename
            // clears its rows and invalidates links which pointed to it.
            let mut paths: BTreeSet<_> = firewall::files(root)?.into_iter().collect();
            let mut old = tx.prepare("SELECT path FROM documents")?;
            for path in old.query_map([], |row| row.get::<_, String>(0))? {
                paths.insert(path?);
            }
            paths
        };
        for path in paths {
            let text = firewall::read(root, &path)?;
            if path == ".gitignore" {
                continue;
            }
            changed |= refresh_document(&tx, &path, text.as_deref(), head, false)?;
        }
        if changed {
            resolve(&tx, false)?;
            tx.execute(
                "UPDATE index_state SET git_head = ?, generation = generation + 1 WHERE id=1",
                [head],
            )?;
        }
        tx.commit()?;
        self.root = Some(root.into());
        Ok(generation as u64 + u64::from(changed))
    }
}

// A name can disappear, become ambiguous, or become unique again. Re-evaluate
// inbound edges as well as newly inserted outbound ones. At curator preflight
// reject reassignment of a resolved link in any untouched document.
pub(super) fn resolve(db: &Connection, curator: bool) -> Result<()> {
    db.execute_batch(
        "UPDATE changed SET target = (
             SELECT CASE WHEN count(*) = 1 THEN min(document_id) END
             FROM aliases WHERE alias = changed.lookup
         );",
    )?;
    if curator
        && db.query_row(
            "SELECT EXISTS(
           SELECT 1 FROM changed c CROSS JOIN edges e ON e.lookup=c.lookup
           WHERE e.target_document IS NOT NULL AND e.target_document IS NOT c.target
        )",
            [],
            |row| row.get::<_, bool>(0),
        )?
    {
        return Err(Error::Forbidden);
    }
    db.execute_batch(
        "UPDATE edges SET target_document = (
            SELECT target FROM changed WHERE changed.lookup = edges.lookup
         ) WHERE lookup IN (SELECT lookup FROM changed);
         DELETE FROM changed;",
    )?;
    Ok(())
}

fn remove_contents(db: &Connection, id: i64) -> rusqlite::Result<()> {
    for query in [
        "INSERT OR IGNORE INTO changed(lookup) SELECT alias FROM aliases WHERE document_id=?",
        "DELETE FROM aliases WHERE document_id=?",
        "DELETE FROM tags WHERE document_id=?",
        "DELETE FROM scopes WHERE document_id=?",
        "DELETE FROM usage WHERE document_id=?",
        "DELETE FROM document_fts WHERE rowid IN (SELECT id FROM sections WHERE document_id=?)",
        "DELETE FROM document_cjk_fts WHERE rowid IN (SELECT id FROM sections WHERE document_id=?)",
        "DELETE FROM sections WHERE document_id=?",
    ] {
        db.prepare(query)?.execute([id])?;
    }
    Ok(())
}

pub(super) fn refresh_document(
    db: &Connection,
    path: &str,
    text: Option<&str>,
    head: Option<&str>,
    curator: bool,
) -> Result<bool> {
    let previous: Option<(i64, String)> = db
        .prepare("SELECT id,blob_oid FROM documents WHERE path=?")?
        .query_row([path], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let Some(text) = text else {
        let Some((id, _)) = previous else {
            return Ok(false);
        };
        remove_contents(db, id)?;
        db.prepare("DELETE FROM documents WHERE id = ?")?
            .execute([id])?;
        return Ok(true);
    };
    let blob = firewall::blob(text.as_bytes());
    if previous.as_ref().is_some_and(|(_, old)| *old == blob) {
        return Ok(false);
    }
    let Some(parsed) = markdown::parse(path, text) else {
        if curator {
            return Err(Error::Forbidden);
        }
        // Keep the last good projection while the editor is between frontmatter
        // writes. Nothing using old byte offsets or old evidence can be served.
        db.prepare(
            "INSERT INTO documents(path, title, blob_oid, status, pinned, index_error)
             VALUES (?, ?, ?, 'draft', 1, 'frontmatter')
             ON CONFLICT(path) DO UPDATE SET blob_oid=excluded.blob_oid, index_error='frontmatter'",
        )?
        .execute(params![path, markdown::stem(path), blob])?;
        return Ok(true);
    };
    if curator && parsed.invalid_link {
        return Err(Error::Forbidden);
    }
    parsed.validate(path)?;
    if let Some((id, _)) = previous {
        remove_contents(db, id)?;
    }
    let meta = &parsed.meta;
    let id: i64 = db.prepare(
        "INSERT INTO documents(path,title,blob_oid,body_hash,status,confidence,pinned,updated_at,indexed_rev)
         VALUES(?,?,?,?,?,?,?,?,?)
         ON CONFLICT(path) DO UPDATE SET
           title=excluded.title, blob_oid=excluded.blob_oid, body_hash=excluded.body_hash,
           status=excluded.status, confidence=excluded.confidence, pinned=excluded.pinned,
           updated_at=excluded.updated_at, indexed_rev=excluded.indexed_rev, index_error=NULL
         RETURNING id",
    )?.query_row(params![
        path, meta.title, blob, momo_base::sha256_hex(text.as_bytes()), meta.status,
        meta.confidence, meta.pinned, meta.updated, head,
    ], |r| r.get(0))?;
    let aliases = [
        path_key(path),
        name_key(markdown::stem(path)),
        name_key(&meta.title),
    ];
    let mut add_alias = db.prepare("INSERT OR IGNORE INTO aliases VALUES(?,?)")?;
    for alias in aliases
        .into_iter()
        .chain(meta.aliases.iter().map(|s| name_key(s)))
    {
        add_alias.execute(params![alias, id])?;
    }
    for tag in &meta.tags {
        db.prepare("INSERT INTO tags VALUES(?,?)")?
            .execute(params![id, tag])?;
    }
    for scope in &meta.scopes {
        db.prepare("INSERT INTO scopes VALUES(?,?)")?
            .execute(params![id, scope])?;
    }

    let mut add_section = db.prepare(
        "INSERT INTO sections(document_id,ordinal,heading,heading_path,level,start_byte,end_byte,body)
         VALUES(?,?,?,?,?,?,?,?)",
    )?;
    let mut add_main = db.prepare(
        "INSERT INTO document_fts(rowid,title,body,path_search,title_parts,body_parts) VALUES(?,?,?,?,?,?)",
    )?;
    let mut add_cjk =
        db.prepare("INSERT INTO document_cjk_fts(rowid,title,body,path_search) VALUES(?,?,?,?)")?;
    let mut sections = Vec::with_capacity(parsed.sections.len());
    let nfc = ComposingNormalizerBorrowed::new_nfc();
    for (ordinal, section) in parsed.sections.iter().enumerate() {
        let body = &text[section.start..section.end];
        add_section.execute(params![
            id,
            ordinal as i64,
            section.heading,
            serde_json::json!(section.hierarchy).to_string(),
            section.level,
            section.start as i64,
            section.end as i64,
            body,
        ])?;
        let section_id = db.last_insert_rowid();
        sections.push(section_id);
        // Document-wide terms live on one row so a large file cannot occupy
        // the entire search window with the same title or file name.
        let mut title = section.heading.clone().unwrap_or_default();
        let mut path_search = String::new();
        if ordinal == 0 {
            if title != meta.title {
                title.push(' ');
                title.push_str(&meta.title);
            }
            path_search = path.replace(['/', '.'], " ");
            for term in meta.tags.iter().chain(&meta.aliases).chain(&meta.scopes) {
                path_search.push(' ');
                path_search.push_str(term);
            }
            let words = parts(&path_search);
            path_search.push(' ');
            path_search.push_str(&words);
        }
        // Search composes decomposed names and text (notably macOS paths).
        // The section and all offsets above still refer to the original bytes.
        let title = nfc.normalize(&title);
        let body = nfc.normalize(body);
        let path_search = nfc.normalize(&path_search);
        add_main.execute(params![
            section_id,
            title.as_ref(),
            body.as_ref(),
            path_search.as_ref(),
            parts(&title),
            parts(&body)
        ])?;
        let title = cjk_terms(&title);
        let body = cjk_terms(&body);
        let path_search = cjk_terms(&path_search);
        if !title.is_empty() || !body.is_empty() || !path_search.is_empty() {
            add_cjk.execute(params![section_id, title, body, path_search])?;
        }
    }
    let mut insert_link = db.prepare(
        "INSERT INTO edges(source_document,source_section,raw_target,target_heading,kind,lookup,excerpt)
         VALUES(?,?,?,?,?,?,?)",
    )?;
    for link in parsed.links {
        let ordinal = parsed
            .sections
            .partition_point(|s| s.start <= link.offset)
            .saturating_sub(1);
        insert_link.execute(params![
            id,
            sections[ordinal],
            link.target,
            link.heading,
            link.kind,
            link.lookup,
            excerpt(text, link.offset),
        ])?;
    }
    db.prepare(
        "INSERT OR IGNORE INTO changed(lookup)
         SELECT alias FROM aliases WHERE document_id=?1
         UNION ALL SELECT lookup FROM edges WHERE source_document=?1",
    )?
    .execute([id])?;
    Ok(true)
}
