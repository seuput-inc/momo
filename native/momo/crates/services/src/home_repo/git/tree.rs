use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use icu_normalizer::ComposingNormalizerBorrowed;

use super::{Error, Git, Result, checked_oid, failure, firewall};
use crate::home_repo::inbox::Edit;

pub(in crate::home_repo) type Tree = BTreeMap<String, String>;

fn portable_key(path: &str) -> String {
    ComposingNormalizerBorrowed::new_nfkc()
        .normalize(path)
        .to_lowercase()
}

fn parse_tree(data: &str) -> Result<Tree> {
    let mut tree = Tree::new();
    let mut seen = BTreeSet::new();
    let mut directories = BTreeMap::new();
    for item in data.split_terminator('\0') {
        let (meta, path) = item.split_once('\t').ok_or(Error::InvalidPath)?;
        let mut fields = meta.split_ascii_whitespace();
        if fields.next() != Some("100644") || fields.next() != Some("blob") {
            return Err(Error::InvalidPath);
        }
        let blob = checked_oid(fields.next().ok_or(Error::InvalidPath)?)?;
        let size = fields
            .next()
            .and_then(|s| s.parse::<usize>().ok())
            .ok_or(Error::InvalidPath)?;
        if size > firewall::FILE_LIMIT {
            return Err(Error::TooLarge);
        }
        firewall::validate_path(path)?;
        // A case-sensitive Git server can contain two spellings of a
        // directory, or a file that shadows another file's parent on macOS
        // and Windows. Reject the whole tree before materializing any prefix.
        for (end, _) in path.match_indices('/') {
            let parent = &path[..end];
            let key = portable_key(parent);
            if seen.contains(&key) || *directories.entry(key).or_insert(parent) != parent {
                return Err(Error::InvalidPath);
            }
        }
        let key = portable_key(path);
        if directories.contains_key(&key) || !seen.insert(key) {
            return Err(Error::InvalidPath);
        }
        tree.insert(path.into(), blob);
    }
    Ok(tree)
}

impl Git {
    pub fn tree(&self, oid: Option<&str>) -> Result<Tree> {
        let Some(oid) = oid else {
            return Ok(Tree::new());
        };
        self.tree_at(&self.root, oid)
    }

    pub(super) fn tree_at(&self, root: &Path, oid: &str) -> Result<Tree> {
        checked_oid(oid)?;
        let listing = self.at(root, &["ls-tree", "-r", "-l", "-z", "--full-tree", oid])?;
        parse_tree(&listing)
    }

    /// Read object bytes without checkout filters. Inspect tree modes/sizes
    /// before asking cat-file for data. Bound each response even for a large vault.
    pub fn blobs(
        &self,
        entries: &[(&str, &str)],
        mut consume: impl FnMut(&str, &str) -> Result<()>,
    ) -> Result<()> {
        for group in entries.chunks(16) {
            let mut input = String::new();
            for (_, oid) in group {
                input.push_str(&checked_oid(oid)?);
                input.push('\n');
            }
            let raw = self.raw_at(&self.root, &["cat-file", "--batch"], Some(input.as_bytes()))?;
            if raw.code != 0 {
                return Err(failure(&raw));
            }
            let mut bytes = raw.stdout.as_slice();
            for &(path, oid) in group {
                let end = bytes
                    .iter()
                    .position(|b| *b == b'\n')
                    .ok_or(Error::InvalidPath)?;
                let size = std::str::from_utf8(&bytes[..end])
                    .ok()
                    .and_then(|s| s.strip_prefix(&format!("{oid} blob ")))
                    .and_then(|s| s.parse::<usize>().ok())
                    .ok_or(Error::InvalidPath)?;
                bytes = &bytes[end + 1..];
                if size > firewall::FILE_LIMIT || bytes.get(size) != Some(&b'\n') {
                    return Err(Error::TooLarge);
                }
                let content = &bytes[..size];
                firewall::validate_file(path, content)?;
                if firewall::blob(content) != oid {
                    return Err(Error::RevisionConflict);
                }
                consume(
                    path,
                    std::str::from_utf8(content).map_err(|_| Error::InvalidPath)?,
                )?;
                bytes = &bytes[size + 1..];
            }
            if !bytes.is_empty() {
                return Err(Error::RemoteRejected);
            }
        }
        Ok(())
    }

    pub fn document(&self, path: &str, oid: Option<&String>) -> Result<Option<String>> {
        let Some(oid) = oid else { return Ok(None) };
        let mut result = None;
        self.blobs(&[(path, oid)], |_, text| {
            result = Some(text.to_owned());
            Ok(())
        })?;
        Ok(result)
    }

    pub fn inspect(&self, from: &Tree, to: &Tree, batch: bool) -> Result<()> {
        let mut size = 0;
        let changed: Vec<_> = to
            .iter()
            .filter(|(path, id)| from.get(*path) != Some(*id))
            .map(|(path, id)| (path.as_str(), id.as_str()))
            .collect();
        self.blobs(&changed, |_, text| {
            size += text.len();
            if batch {
                firewall::validate_batch(size)?;
            }
            Ok(())
        })
    }

    /// A publication may add exactly one checked commit to the observed remote
    /// tip. No unexamined intermediate commit can hide a subsequently deleted file.
    pub fn publication(&self, base: Option<&str>, oid: &str) -> Result<Tree> {
        let commit = self.cmd(&[
            "show",
            "--no-show-signature",
            "-s",
            "--format=%P%x00%B",
            &checked_oid(oid)?,
        ])?;
        let (parent, message) = commit.split_once('\0').ok_or(Error::RemoteRejected)?;
        if parent != base.unwrap_or_default() {
            return Err(Error::RevisionConflict);
        }
        firewall::validate_text(message)?;
        let tree = self.tree(Some(oid))?;
        self.inspect(&self.tree(base)?, &tree, true)?;
        Ok(tree)
    }

    /// Reconstruct the exact working tree recorded by the save journal. Only
    /// differences from this view may need writing during materialization.
    pub fn overlay(mut tree: Tree, edits: &[Edit]) -> Tree {
        for edit in edits {
            match edit.blob() {
                Some(oid) => {
                    tree.insert(edit.path.clone(), oid);
                }
                None => {
                    tree.remove(&edit.path);
                }
            }
        }
        tree
    }

    /// A real staged change, an external commit or a file not saved by this
    /// binding defers publishing. Compare raw hashes even for ignored files and
    /// files hidden by Git's assume-unchanged bit.
    pub fn unchanged(&self, base: Option<&str>, tree: &Tree, edits: &[Edit]) -> Result<()> {
        if self.head()?.as_deref() != base || !self.index_matches(base)? {
            return Err(Error::RevisionConflict);
        }
        let expected = Self::overlay(tree.clone(), edits);
        let actual = firewall::files(&self.root)?;
        if actual.len() != expected.len() {
            return Err(Error::RevisionConflict);
        }
        for path in actual {
            let content = firewall::read(&self.root, &path)?.ok_or(Error::RevisionConflict)?;
            if expected.get(&path) != Some(&firewall::blob(content.as_bytes())) {
                return Err(Error::RevisionConflict);
            }
        }
        Ok(())
    }

    fn index_matches(&self, head: Option<&str>) -> Result<bool> {
        if let Some(head) = head {
            let diff = self.raw_at(
                &self.root,
                &["diff-index", "--cached", "--quiet", head, "--"],
                None,
            )?;
            return Ok(diff.code == 0);
        }
        Ok(self.cmd(&["ls-files", "-z"])?.is_empty())
    }

    /// Recoverable materialization. Check every old blob again under the
    /// atomic writer. A completed prefix survives a crash or ENOSPC. Only a
    /// previously clean index is advanced and update-ref compares the old HEAD.
    pub fn install(&self, old: Option<&str>, oid: &str, edits: &[Edit]) -> Result<()> {
        let current = self.head()?;
        if current.as_deref() == Some(oid) {
            return Ok(());
        }
        if current.as_deref() != old
            || !(self.index_matches(old)? || self.index_matches(Some(oid))?)
        {
            return Err(Error::RevisionConflict);
        }
        let before = Self::overlay(self.tree(old)?, edits);
        let after = self.tree(Some(oid))?;
        let writes: Vec<_> = after
            .iter()
            .filter(|(p, h)| before.get(*p) != Some(*h))
            .map(|(p, h)| (p.as_str(), h.as_str()))
            .collect();
        self.blobs(&writes, |path, text| {
            if firewall::read(&self.root, path)?.as_deref() != Some(text) {
                firewall::write(
                    &self.root,
                    path,
                    before.get(path).map(String::as_str),
                    Some(text),
                )?;
            }
            Ok(())
        })?;
        for (path, expected) in &before {
            if !after.contains_key(path) && firewall::read(&self.root, path)?.is_some() {
                firewall::write(&self.root, path, Some(expected), None)?;
            }
        }
        if !self.index_matches(Some(oid))? {
            if !self.index_matches(old)? {
                return Err(Error::RevisionConflict);
            }
            match old {
                Some(old) => self.cmd(&["read-tree", "-i", "-m", old, oid])?,
                None => self.cmd(&["read-tree", "-i", "-m", oid])?,
            };
        }
        if !self.index_matches(Some(oid))? {
            return Err(Error::RevisionConflict);
        }
        self.cmd(&["update-ref", &self.branch, oid, old.unwrap_or("")])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portable_tree_rejects_case_aliases_and_parent_file_collisions_in_either_order() {
        let entry = |path: &str| format!("100644 blob {} 1\t{path}\0", "a".repeat(40));
        assert!(parse_tree(&(entry("Docs/a.md") + &entry("Docs/b.md"))).is_ok());
        for (a, b) in [
            ("Docs/a.md", "docs/b.md"),
            ("Notes.md", "notes.md/draft.md"),
            ("docs/notes.md", "docs/NOTES.MD"),
            ("한글.md", "한글.md"),
        ] {
            for (first, second) in [(a, b), (b, a)] {
                assert_eq!(
                    parse_tree(&(entry(first) + &entry(second))),
                    Err(Error::InvalidPath)
                );
            }
        }
    }
}
