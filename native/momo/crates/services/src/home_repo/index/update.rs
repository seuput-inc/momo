use std::collections::BTreeSet;
use std::path::Path;

use icu_normalizer::ComposingNormalizerBorrowed;
use rusqlite::{CachedStatement, Connection, OptionalExtension, params};

use super::markdown::{self, name_key, path_key};
use super::terms::{cjk_terms, parts};
use super::{Error, Index, Result, excerpt, firewall, select};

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
        let (generation, previous): (i64, Option<String>) = select(
            &tx,
            "SELECT generation, git_head FROM index_state WHERE id=1",
        )?
        .query_row([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        let empty = rebuild || generation == 0;
        let mut changed = empty || previous.as_deref() != head;
        if rebuild {
            tx.execute_batch(
                "DELETE FROM document_fts;
                 DELETE FROM document_cjk_fts;
                 DELETE FROM edges;
                 DELETE FROM documents;",
            )?;
        }
        let mut paths = if let Some(paths) = paths.filter(|_| incremental) {
            paths.to_vec()
        } else {
            let mut paths = firewall::files(root)?;
            // Include unobserved deletes and renames on a full reconciliation.
            if !empty {
                let mut old = tx.prepare_cached("SELECT path FROM documents")?;
                for path in old.query_map([], |row| row.get::<_, String>(0))? {
                    paths.push(path?);
                }
            }
            paths
        };
        paths.sort_unstable();
        paths.dedup();
        {
            let mut batch = Batch::new(&tx, empty)?;
            for path in paths {
                let text = firewall::read(root, &path)?;
                if path != ".gitignore" {
                    changed |= batch.document(&path, text.as_deref(), head, false)?;
                }
            }
        }
        if changed {
            if empty {
                // Every edge is new. Resolve once after all names are known.
                tx.execute_batch(
                    "UPDATE edges SET target_document = (
                        SELECT CASE WHEN count(*)=1 THEN min(document_id) END
                        FROM (SELECT document_id FROM aliases WHERE alias=edges.lookup LIMIT 2)
                     );",
                )?;
            } else {
                resolve(&tx, false)?;
            }
            tx.prepare_cached(
                "UPDATE index_state SET git_head = ?, generation = generation + 1 WHERE id=1",
            )?
            .execute([head])?;
        }
        tx.commit()?;
        self.root = Some(root.into());
        Ok(generation as u64 + u64::from(changed))
    }
}

// Only a changed name can change an untouched document's links. A new edge
// resolves directly on insertion. For the curator preflight it starts
// unresolved so the reassignment check sees only previously resolved edges.
pub(super) fn resolve(db: &Connection, curator: bool) -> Result<()> {
    // A body-only edit already resolved each of its outgoing edges on
    // insertion. Avoid preparing or running any bulk edge update.
    if !select(db, "SELECT EXISTS(SELECT 1 FROM changed)")?
        .query_row([], |r| r.get::<_, bool>(0))?
    {
        return Ok(());
    }
    db.execute_batch(
        "UPDATE changed SET target = (
             SELECT CASE WHEN count(*)=1 THEN min(document_id) END
             FROM (SELECT document_id FROM aliases WHERE alias=changed.lookup LIMIT 2)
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

// Keep hot statements for the lifetime of this transaction. They are also
// used for a curator's rollback-only projection, on the same connection.
pub(super) struct Batch<'db> {
    db: &'db Connection,
    empty: bool,
    find: CachedStatement<'db>,
    upsert: CachedStatement<'db>,
    add_alias: CachedStatement<'db>,
    touch: CachedStatement<'db>,
    add_tag: CachedStatement<'db>,
    add_scope: CachedStatement<'db>,
    add_section: CachedStatement<'db>,
    add_main: CachedStatement<'db>,
    add_cjk: CachedStatement<'db>,
    add_link: CachedStatement<'db>,
}

impl<'db> Batch<'db> {
    pub(super) fn new(db: &'db Connection, empty: bool) -> Result<Self> {
        Ok(Self {
            db,
            empty,
            find: db.prepare_cached("SELECT id,blob_oid FROM documents WHERE path=?")?,
            upsert: db.prepare_cached(
                "INSERT INTO documents(path,title,blob_oid,body_hash,status,confidence,pinned,updated_at,indexed_rev)
                 VALUES(?,?,?,?,?,?,?,?,?)
                 ON CONFLICT(path) DO UPDATE SET
                   title=excluded.title, blob_oid=excluded.blob_oid, body_hash=excluded.body_hash,
                   status=excluded.status, confidence=excluded.confidence, pinned=excluded.pinned,
                   updated_at=excluded.updated_at, indexed_rev=excluded.indexed_rev, index_error=NULL
                 RETURNING id",
            )?,
            add_alias: db.prepare_cached("INSERT OR IGNORE INTO aliases VALUES(?,?)")?,
            touch: db.prepare_cached("INSERT OR IGNORE INTO changed(lookup) VALUES(?)")?,
            add_tag: db.prepare_cached("INSERT INTO tags VALUES(?,?)")?,
            add_scope: db.prepare_cached("INSERT INTO scopes VALUES(?,?)")?,
            add_section: db.prepare_cached(
                "INSERT INTO sections(document_id,ordinal,heading,heading_path,level,start_byte,end_byte,body)
                 VALUES(?,?,?,?,?,?,?,?)",
            )?,
            add_main: db.prepare_cached(
                "INSERT INTO document_fts(rowid,title,body,path_search,title_parts,body_parts) VALUES(?,?,?,?,?,?)",
            )?,
            add_cjk: db.prepare_cached("INSERT INTO document_cjk_fts(rowid,title,body,path_search) VALUES(?,?,?,?)")?,
            add_link: db.prepare_cached(
                "INSERT INTO edges(source_document,source_section,raw_target,target_heading,kind,lookup,excerpt,target_document)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,CASE WHEN ?8 THEN (
                    SELECT CASE WHEN count(*)=1 THEN min(document_id) END
                    FROM (SELECT document_id FROM aliases WHERE alias=?6 LIMIT 2)
                 ) END)",
            )?,
        })
    }

    pub(super) fn document(
        &mut self,
        path: &str,
        text: Option<&str>,
        head: Option<&str>,
        curator: bool,
    ) -> Result<bool> {
        let previous: Option<(i64, String)> = if self.empty {
            None
        } else {
            self.find
                .query_row([path], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?
        };
        let Some(text) = text else {
            let Some((id, _)) = previous else {
                return Ok(false);
            };
            self.db.execute("INSERT OR IGNORE INTO changed(lookup) SELECT alias FROM aliases WHERE document_id=?", [id])?;
            self.remove_tail(id, 0)?;
            self.db
                .execute("DELETE FROM documents WHERE id = ?", [id])?;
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
            self.db.execute(
                "INSERT INTO documents(path, title, blob_oid, status, pinned, index_error)
                 VALUES (?, ?, ?, 'draft', 1, 'frontmatter')
                 ON CONFLICT(path) DO UPDATE SET blob_oid=excluded.blob_oid, index_error='frontmatter'",
                params![path, markdown::stem(path), blob],
            )?;
            return Ok(true);
        };
        if curator && parsed.invalid_link {
            return Err(Error::Forbidden);
        }
        parsed.validate(path)?;
        let meta = &parsed.meta;
        let id: i64 = self.upsert.query_row(
            params![
                path,
                meta.title,
                blob,
                momo_base::sha256_hex(text.as_bytes()),
                meta.status,
                meta.confidence,
                meta.pinned,
                meta.updated,
                head,
            ],
            |r| r.get(0),
        )?;
        let replacing = previous.is_some();
        if replacing {
            for query in [
                "DELETE FROM tags WHERE document_id=?",
                "DELETE FROM scopes WHERE document_id=?",
                "DELETE FROM usage WHERE document_id=?",
                "DELETE FROM code_drift WHERE document_id=?",
                // A reference definition elsewhere can retarget even an
                // otherwise unmodified Markdown section.
                "DELETE FROM edges WHERE source_document=?",
            ] {
                self.db.prepare_cached(query)?.execute([id])?;
            }
            self.remove_tail(id, parsed.sections.len())?;
        }
        self.aliases(id, path, meta, replacing)?;
        for tag in &meta.tags {
            self.add_tag.execute(params![id, tag])?;
        }
        for scope in &meta.scopes {
            self.add_scope.execute(params![id, scope])?;
        }
        let mut sections = Vec::with_capacity(parsed.sections.len());
        let nfc = ComposingNormalizerBorrowed::new_nfc();
        for (ordinal, section) in parsed.sections.iter().enumerate() {
            let body = &text[section.start..section.end];
            let hierarchy = serde_json::to_string(&section.hierarchy).expect("section ordinals");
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
                if words != path_search {
                    path_search.push(' ');
                    path_search.push_str(&words);
                }
            }
            let title = nfc.normalize(&title);
            let path_search = nfc.normalize(&path_search);
            if replacing
                && let Some(saved) = self.reuse(
                    id,
                    ordinal,
                    section,
                    body,
                    &hierarchy,
                    (&title, &path_search),
                )?
            {
                sections.push(saved);
                continue;
            }
            self.add_section.execute(params![
                id,
                ordinal as i64,
                section.heading,
                hierarchy,
                section.level,
                section.start as i64,
                section.end as i64,
                body,
            ])?;
            let section_id = self.db.last_insert_rowid();
            sections.push(section_id);
            // FTS composes decomposed names and text (notably macOS paths).
            // The section and all offsets above still refer to the original bytes.
            let body = nfc.normalize(body);
            self.add_main.execute(params![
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
                self.add_cjk
                    .execute(params![section_id, title, body, path_search])?;
            }
        }
        for link in parsed.links {
            let ordinal = parsed
                .sections
                .partition_point(|s| s.start <= link.offset)
                .saturating_sub(1);
            self.add_link.execute(params![
                id,
                sections[ordinal],
                link.target,
                link.heading,
                link.kind,
                link.lookup,
                excerpt(text, link.offset),
                !self.empty && !curator,
            ])?;
            if curator {
                self.touch.execute([link.lookup])?;
            }
        }
        Ok(true)
    }

    fn aliases(
        &mut self,
        id: i64,
        path: &str,
        meta: &markdown::Metadata,
        replacing: bool,
    ) -> Result<()> {
        let mut old = if replacing {
            self.db
                .prepare_cached("SELECT alias FROM aliases WHERE document_id=?")?
                .query_map([id], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<BTreeSet<_>>>()?
        } else {
            BTreeSet::new()
        };
        let aliases = [
            path_key(path),
            name_key(markdown::stem(path)),
            name_key(&meta.title),
        ];
        for alias in aliases
            .into_iter()
            .chain(meta.aliases.iter().map(|s| name_key(s)))
        {
            if !old.remove(&alias)
                && self.add_alias.execute(params![alias, id])? != 0
                && !self.empty
            {
                self.touch.execute([alias])?;
            }
        }
        for alias in old {
            self.db.execute(
                "DELETE FROM aliases WHERE alias=? AND document_id=?",
                params![alias, id],
            )?;
            self.touch.execute([alias])?;
        }
        Ok(())
    }

    fn remove_tail(&self, id: i64, first: usize) -> Result<()> {
        for query in [
            "DELETE FROM document_fts WHERE rowid IN (SELECT id FROM sections WHERE document_id=? AND ordinal>=?)",
            "DELETE FROM document_cjk_fts WHERE rowid IN (SELECT id FROM sections WHERE document_id=? AND ordinal>=?)",
            "DELETE FROM sections WHERE document_id=? AND ordinal>=?",
        ] {
            self.db
                .prepare_cached(query)?
                .execute(params![id, first as i64])?;
        }
        Ok(())
    }

    fn reuse(
        &self,
        document: i64,
        ordinal: usize,
        section: &markdown::Section,
        body: &str,
        hierarchy: &str,
        (title, path_search): (&str, &str),
    ) -> Result<Option<i64>> {
        let prior = self.db.prepare_cached(
            "SELECT s.id, s.heading IS ?3 AND s.body=?4 AND f.title=?5 AND f.path_search=?6
             FROM sections s JOIN document_fts f ON f.rowid=s.id WHERE s.document_id=?1 AND s.ordinal=?2"
        )?.query_row(
            params![document, ordinal as i64, section.heading, body, title, path_search],
            |r| Ok((r.get::<_,i64>(0)?, r.get::<_,bool>(1)?)),
        ).optional()?;
        let Some((id, unchanged)) = prior else {
            return Ok(None);
        };
        if unchanged {
            self.db
                .prepare_cached(
                    "UPDATE sections SET heading_path=?1,level=?2,start_byte=?3,end_byte=?4
                 WHERE id=?5 AND (heading_path!=?1 OR level!=?2 OR start_byte!=?3 OR end_byte!=?4)",
                )?
                .execute(params![
                    hierarchy,
                    section.level,
                    section.start as i64,
                    section.end as i64,
                    id
                ])?;
            Ok(Some(id))
        } else {
            for query in [
                "DELETE FROM document_fts WHERE rowid=?",
                "DELETE FROM document_cjk_fts WHERE rowid=?",
                "DELETE FROM sections WHERE id=?",
            ] {
                self.db.prepare_cached(query)?.execute([id])?;
            }
            Ok(None)
        }
    }
}
