//! Curator-only preflight. Project the batch on the live index, including
//! its alias resolution, in a transaction which is always rolled back. This
//! checks the proposed graph without writing the tree or re-indexing it.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use rusqlite::OptionalExtension;

use super::super::inbox::Edit;
use super::{
    Error, Index, Result, firewall, markdown, terms::normalized, update, validate_document,
};

type Broken = HashSet<(String, String, String)>;

impl Index {
    pub(in crate::home_repo) fn validate_edits(&self, root: &Path, edits: &[Edit]) -> Result<()> {
        if self.root.as_deref() != Some(root) {
            return Err(Error::IndexRebuilding);
        }
        let tx = self.db.unchecked_transaction()?;
        tx.execute_batch("CREATE TEMP TABLE proposed(path TEXT PRIMARY KEY) WITHOUT ROWID;")?;
        let mut bytes = 0usize;
        for edit in edits {
            validate_document(&edit.path)?;
            let text = edit.text.as_deref().ok_or(Error::Forbidden)?;
            bytes = bytes.saturating_add(text.len());
            firewall::validate_batch(bytes)?;
            edit.check()?;
            let old = firewall::read(root, &edit.path)?.map(|text| firewall::blob(text.as_bytes()));
            let cached: Option<(String, bool)> = tx
                .query_row(
                    "SELECT blob_oid, pinned FROM documents WHERE path=? AND index_error IS NULL",
                    [&edit.path],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            if cached.as_ref().map(|(id, _)| id) != old.as_ref() {
                return Err(Error::RevisionConflict);
            }
            if cached.is_some_and(|(_, pinned)| pinned) {
                return Err(Error::Forbidden);
            }
            tx.execute("INSERT INTO proposed VALUES(?)", [&edit.path])?;
        }
        let prior = self.broken(false)?;
        {
            let mut batch = update::Batch::new(&tx, false)?;
            for edit in edits {
                batch.document(&edit.path, edit.text.as_deref(), None, true)?;
            }
        }
        update::resolve(&tx, true)?;
        if !self.broken(true)?.is_subset(&prior)
            || tx.query_row(
                "WITH RECURSIVE successors(origin, id) AS (
               SELECT d.id, e.target_document FROM proposed p
               JOIN documents d ON d.path=p.path JOIN edges e ON e.source_document=d.id
               WHERE e.kind='superseded_by'
               UNION
               SELECT s.origin, e.target_document FROM successors s
               JOIN edges e ON e.source_document=s.id WHERE e.kind='superseded_by'
             ) SELECT EXISTS(SELECT 1 FROM successors WHERE origin=id)",
                [],
                |r| r.get::<_, bool>(0),
            )?
        {
            return Err(Error::Forbidden);
        }
        tx.rollback()?;
        Ok(())
    }

    // Check only edges touching the batch. An existing unresolved wiki name in
    // an owner's draft should not prevent an unrelated correction on the page.
    fn broken(&self, verify_files: bool) -> Result<Broken> {
        let mut stmt = self.db.prepare(
            "WITH touched AS (SELECT d.id FROM proposed p JOIN documents d ON d.path=p.path)
             SELECT s.path, e.kind, e.raw_target, e.target_heading, t.id, t.path,
                    t.id IN (SELECT id FROM touched),
                    CASE e.kind
                      WHEN 'supersedes' THEN t.status='superseded' AND NOT t.pinned AND EXISTS(
                        SELECT 1 FROM edges r WHERE r.source_document=t.id
                        AND r.target_document=s.id AND r.kind='superseded_by')
                      WHEN 'superseded_by' THEN s.status='superseded' AND NOT s.pinned AND EXISTS(
                        SELECT 1 FROM edges r WHERE r.source_document=t.id
                        AND r.target_document=s.id AND r.kind='supersedes')
                      ELSE 1 END
             FROM edges e JOIN documents s ON e.source_document=s.id
             LEFT JOIN documents t ON e.target_document=t.id AND t.index_error IS NULL
             WHERE e.source_document IN (SELECT id FROM touched)
                OR e.target_document IN (SELECT id FROM touched)",
        )?;
        let mut rows = stmt.query([])?;
        let mut invalid = Broken::new();
        let mut verified = HashSet::new();
        let mut headings = HashMap::new();
        while let Some(row) = rows.next()? {
            let edge = (row.get(0)?, row.get(1)?, row.get(2)?);
            let Some(target) = row.get::<_, Option<i64>>(4)? else {
                invalid.insert(edge);
                continue;
            };
            if verify_files && !row.get::<_, bool>(6)? && verified.insert(target) {
                self.current(&row.get::<_, String>(5)?)?;
            }
            if !row.get::<_, bool>(7)? {
                invalid.insert(edge);
                continue;
            }
            if let Some(fragment) = row.get::<_, Option<String>>(3)?
                && !self.has_heading(target, &fragment, &mut headings)?
            {
                invalid.insert(edge);
            }
        }
        Ok(invalid)
    }

    // Use exactly the same title and slug lookup for diagnostics and edits.
    pub(super) fn has_heading(
        &self,
        target: i64,
        fragment: &str,
        headings: &mut HashMap<i64, HashSet<String>>,
    ) -> Result<bool> {
        if let std::collections::hash_map::Entry::Vacant(entry) = headings.entry(target) {
            let mut stmt = self.db.prepare(
                "SELECT heading FROM sections WHERE document_id=? AND heading IS NOT NULL",
            )?;
            let mut names = HashSet::new();
            for title in stmt.query_map([target], |r| r.get::<_, String>(0))? {
                names.extend(markdown::anchors(&title?));
            }
            entry.insert(names);
        }
        Ok(headings[&target].contains(&normalized(fragment)))
    }
}
