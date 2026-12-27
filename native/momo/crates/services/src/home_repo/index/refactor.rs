//! Materialize a small set of local repairs against the indexed blobs.
//! The adviser may select a pair, never write Markdown or name a file.
use super::{Error, Index, Repair, RepairKind, Result, markdown};
use crate::home_repo::curator::{DocumentEdit, RefactorPair, check_prose, markdown as edit};
use momo_base::yaml;
use serde_json::json;

pub(in crate::home_repo) struct Patch {
    pub edits: Vec<DocumentEdit>,
    pub pair: Option<RefactorPair>,
}

struct Page {
    doc: DocumentEdit,
    parsed: markdown::Parsed,
}

impl Page {
    fn body(&self) -> &str {
        &self.doc.markdown[self.parsed.sections[0].start..]
    }

    fn points_to(&self, kind: &str, path: &str) -> bool {
        let lookup = markdown::path_key(path);
        self.parsed
            .links
            .iter()
            .any(|edge| edge.kind == kind && edge.lookup == lookup)
    }

    // A heading or list entry in fenced code is not a link. Keep ambiguous
    // documents out of the batch before requesting advice or taking a lease.
    fn reparse(&mut self) -> Result<()> {
        self.parsed =
            markdown::parse(&self.doc.path, &self.doc.markdown).ok_or(Error::Forbidden)?;
        if self.parsed.invalid_link {
            return Err(Error::Forbidden);
        }
        Ok(())
    }

    /// Plain Markdown can acquire a conventional header. A leading
    /// horizontal rule must never be reinterpreted as the owner's YAML.
    fn header(&mut self) -> Result<(usize, usize, usize)> {
        let text = &mut self.doc.markdown;
        let start = text.len() - text.trim_start_matches('\u{feff}').len();
        if markdown::frontmatter(text).ok_or(Error::Forbidden)?.1 == start {
            if text[start..]
                .lines()
                .next()
                .is_some_and(|line| line.trim_end() == "---")
            {
                return Err(Error::Forbidden);
            }
            let lf = edit::newline(text);
            text.insert_str(start, &format!("---{lf}status: active{lf}---{lf}"));
        }
        edit::frontmatter(text)
    }

    fn supersedes(&mut self, source: &str) -> Result<()> {
        let (start, end, _) = self.header()?;
        let header = &self.doc.markdown[start..end];
        let next = json!({"supersedes": edit::relation(&self.doc.path, source)});
        let edited = yaml::edit(header, &json!({}), &next).map_err(|_| Error::Forbidden)?;
        self.doc.markdown.replace_range(start..end, &edited);
        Ok(())
    }
}

impl Index {
    fn editable(&self, path: String) -> Result<Page> {
        let (text, blob) = self.current(&path)?;
        let parsed = markdown::parse(&path, &text).ok_or(Error::RevisionConflict)?;
        parsed.validate(&path)?;
        if parsed.meta.pinned || parsed.meta.status != "active" {
            return Err(Error::Forbidden);
        }
        Ok(Page {
            doc: DocumentEdit {
                path,
                expected_blob: Some(blob),
                markdown: text,
            },
            parsed,
        })
    }

    pub(in crate::home_repo) fn patch(&self, repair: Repair) -> Result<Patch> {
        let mut source = self.editable(repair.source)?;
        let mut target = self.editable(repair.target)?;
        if source.parsed.meta.scopes != target.parsed.meta.scopes || target.parsed.invalid_link {
            return Err(Error::Forbidden);
        }
        if repair.kind == RepairKind::Link {
            edit::related(&mut source.doc.markdown, [&*target.doc.path]);
            source.reparse()?;
            if !source.points_to("wiki", &target.doc.path) {
                return Err(Error::Forbidden);
            }
            return Ok(Patch {
                edits: vec![source.doc],
                pair: None,
            });
        }

        let pair = match repair.kind {
            RepairKind::Similar => {
                // Check the entire originals before selecting any passage.
                // Leave long or incomplete cases for the owner to review.
                check_prose(&source.doc.markdown)?;
                check_prose(&target.doc.markdown)?;
                let pair = RefactorPair {
                    source_title: source.parsed.meta.title.clone(),
                    source_excerpt: source.body().trim().to_owned(),
                    target_title: target.parsed.meta.title.clone(),
                    target_excerpt: target.body().trim().to_owned(),
                };
                pair.check()?;
                Some(pair)
            }
            RepairKind::Duplicate if source.body() == target.body() => None,
            RepairKind::Superseded
                if source.points_to("superseded_by", &target.doc.path)
                    || target.points_to("supersedes", &source.doc.path) =>
            {
                None
            }
            _ => return Err(Error::Forbidden),
        };
        source.header()?;
        edit::supersede(&mut source.doc, &target.doc.path)?;
        source.reparse()?;
        if !source.points_to("superseded_by", &target.doc.path)
            || !source.points_to("wiki", &target.doc.path)
        {
            return Err(Error::Forbidden);
        }
        let mut edits = Vec::new();
        if !target.points_to("supersedes", &source.doc.path) {
            // Never overwrite an independent, possibly multi-valued relation.
            if target
                .parsed
                .links
                .iter()
                .any(|edge| edge.kind == "supersedes")
            {
                return Err(Error::Forbidden);
            }
            target.supersedes(&source.doc.path)?;
            if pair.is_some() {
                // Keep a visible source citation even for readers that do
                // not understand frontmatter. Both original texts survive.
                edit::list(
                    &mut target.doc.markdown,
                    "Sources",
                    [format!("- [[{}]]", edit::target(&source.doc.path))],
                );
            }
            target.reparse()?;
            if !target.points_to("supersedes", &source.doc.path)
                || (pair.is_some() && !target.points_to("wiki", &source.doc.path))
            {
                return Err(Error::Forbidden);
            }
            edits.push(target.doc);
        }
        edits.push(source.doc);
        Ok(Patch { edits, pair })
    }
}
