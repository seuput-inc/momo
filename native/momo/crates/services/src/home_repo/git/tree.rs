use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use icu_normalizer::ComposingNormalizerBorrowed;

use super::{Error, Git, Result, checked_oid, failure, firewall};
use crate::home_repo::firewall::{Blocked, Reason};
use crate::home_repo::inbox::Edit;
use crate::home_repo::index;

pub(in crate::home_repo) type Tree = BTreeMap<String, String>;
const BLOB_GROUP: usize = 16;

fn portable_key(path: &str) -> String {
    ComposingNormalizerBorrowed::new_nfkc()
        .normalize(path)
        .to_lowercase()
}

/// Even in a rejected snapshot, never dereference links, submodules,
/// executable files or oversized objects. Paths are untrusted at this point.
fn regular_blobs(data: &[u8], mut skip: impl FnMut(&str, Reason)) -> Result<Vec<(&str, String)>> {
    let mut files = Vec::new();
    if data.is_empty() {
        return Ok(files);
    }
    let listing = data.strip_suffix(&[0]).ok_or(Error::InvalidPath)?;
    for item in listing.split(|b| *b == 0) {
        let Ok(item) = std::str::from_utf8(item) else {
            skip("", Reason::InvalidPath);
            continue;
        };
        let (meta, path) = item.split_once('\t').ok_or(Error::InvalidPath)?;
        let mut fields = meta.split_ascii_whitespace();
        let mode = fields.next();
        if mode != Some("100644") || fields.next() != Some("blob") {
            skip(
                path,
                if mode == Some("120000") {
                    Reason::Symlink
                } else {
                    Reason::Unsupported
                },
            );
            continue;
        }
        let blob = checked_oid(fields.next().ok_or(Error::InvalidPath)?)?;
        let size = fields
            .next()
            .and_then(|s| s.parse::<usize>().ok())
            .ok_or(Error::InvalidPath)?;
        if size > firewall::FILE_LIMIT {
            skip(path, Reason::TooLarge);
            continue;
        }
        files.push((path, blob));
    }
    Ok(files)
}

fn parse_tree(data: &[u8], blocked: &mut Blocked) -> Result<Tree> {
    let mut tree = Tree::new();
    let mut seen = BTreeSet::new();
    let mut directories = BTreeMap::new();
    'entries: for (path, blob) in regular_blobs(data, |path, reason| blocked.add(path, reason))? {
        if let Err(error) = firewall::check_path(path) {
            blocked.collect(error)?;
            continue;
        }
        // A case-sensitive Git server can contain two spellings of a
        // directory, or a file that shadows another file's parent on macOS
        // and Windows. Reject the whole tree before materializing any prefix.
        for (end, _) in path.match_indices('/') {
            let parent = &path[..end];
            let key = portable_key(parent);
            if seen.contains(&key) || *directories.entry(key).or_insert(parent) != parent {
                blocked.add(path, Reason::Collision);
                continue 'entries;
            }
        }
        let key = portable_key(path);
        if directories.contains_key(&key) || !seen.insert(key) {
            blocked.add(path, Reason::Collision);
            continue;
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
        let mut blocked = Blocked::default();
        let tree = self.list_tree(root, oid, &mut blocked)?;
        blocked.finish()?;
        Ok(tree)
    }

    fn listing(&self, root: &Path, oid: &str) -> Result<Vec<u8>> {
        checked_oid(oid)?;
        let listing = self.raw_at(
            root,
            &["ls-tree", "-r", "-l", "-z", "--full-tree", oid],
            None,
        )?;
        if listing.code != 0 {
            return Err(failure(&listing));
        }
        Ok(listing.stdout)
    }

    fn list_tree(&self, root: &Path, oid: &str, blocked: &mut Blocked) -> Result<Tree> {
        parse_tree(&self.listing(root, oid)?, blocked)
    }

    /// Read the rejected source by object ID only. No checkout, filename
    /// interpolation, path-based reads or transfer of its Git history.
    pub fn import_markdown(
        &self,
        oid: &str,
        mut accept: impl FnMut(&str, String) -> Result<()>,
    ) -> Result<Skipped> {
        let mut skipped = Skipped::default();
        let data = self.listing(&self.root, oid)?;
        let files = regular_blobs(&data, |_, reason| match reason {
            Reason::TooLarge => skipped.large += 1,
            _ => skipped.unsafe_file += 1,
        })?;
        let markdown: Vec<_> = files
            .iter()
            .filter_map(|(path, oid)| {
                if path.rsplit_once('.').is_some_and(|(_, ext)| {
                    ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown")
                }) {
                    Some((*path, oid.as_str()))
                } else {
                    skipped.other += 1;
                    None
                }
            })
            .collect();
        // A credential can also be quoted without its label in an earlier
        // document. Scan bounded blobs first without holding all the bodies.
        let mut redactor = firewall::Redactor::default();
        self.read_blobs(&markdown, |_, bytes| {
            if let Ok(text) = std::str::from_utf8(bytes) {
                redactor.observe(text)?;
            }
            Ok(())
        })?;
        self.read_blobs(&markdown, |path, bytes| {
            let text = std::str::from_utf8(bytes)
                .ok()
                .and_then(|text| redactor.sanitize(text));
            match text {
                Some(text)
                    if index::check_metadata("document.md", &text).is_ok()
                        && index::check_replacement(None, &text).is_ok() =>
                {
                    accept(path, text)?
                }
                _ => skipped.unsafe_file += 1,
            }
            Ok(())
        })?;
        Ok(skipped)
    }

    /// The partial tree is private to preflight. Only entries with admitted
    /// modes, paths and lengths can ever reach cat-file.
    pub fn inspect_remote(&self, from: &Tree, oid: &str) -> Result<()> {
        let mut blocked = Blocked::default();
        let to = self.list_tree(&self.root, oid, &mut blocked)?;
        self.inspect_changes(from, &to, false, blocked)
    }

    /// Read object bytes without checkout filters. Inspect tree modes/sizes
    /// before asking cat-file for data. Bound each response even for a large vault.
    fn blobs(
        &self,
        entries: &[(&str, &str)],
        mut consume: impl FnMut(&str, Result<&str>) -> Result<()>,
    ) -> Result<()> {
        self.read_blobs(entries, |path, content| {
            consume(path, firewall::checked_file(path, content))
        })
    }

    fn read_blobs(
        &self,
        entries: &[(&str, &str)],
        mut consume: impl FnMut(&str, &[u8]) -> Result<()>,
    ) -> Result<()> {
        for group in entries.chunks(BLOB_GROUP) {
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
                if size > firewall::FILE_LIMIT {
                    return Err(Reason::TooLarge.at(path));
                }
                if bytes.get(size) != Some(&b'\n') {
                    return Err(Error::RemoteRejected);
                }
                let content = &bytes[..size];
                if firewall::blob(content) != oid {
                    return Err(Error::RevisionConflict);
                }
                consume(path, content)?;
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
            result = Some(text?.to_owned());
            Ok(())
        })?;
        Ok(result)
    }

    pub fn inspect(&self, from: &Tree, to: &Tree, batch: bool) -> Result<()> {
        self.inspect_changes(from, to, batch, Blocked::default())
    }

    fn inspect_changes(
        &self,
        from: &Tree,
        to: &Tree,
        batch: bool,
        mut blocked: Blocked,
    ) -> Result<()> {
        let mut size = 0;
        let changed: Vec<_> = to
            .iter()
            .filter(|(path, id)| from.get(*path) != Some(*id))
            .map(|(path, id)| (path.as_str(), id.as_str()))
            .collect();
        // Healthy trees require a full check. Once rejected, read at most
        // four more groups (16 MiB worst case) to diagnose other files.
        let mut extra = 4;
        for group in changed.chunks(BLOB_GROUP) {
            if !blocked.is_empty() {
                if extra == 0 {
                    blocked.truncate();
                    break;
                }
                extra -= 1;
            }
            self.blobs(group, |path, text| {
                let text = match text {
                    Ok(text) => text,
                    Err(error) => return blocked.collect(error),
                };
                size += text.len();
                if batch {
                    firewall::check_batch(path, size)?;
                }
                if let Err(error) = index::check_metadata(path, text) {
                    blocked.collect(error)?;
                }
                Ok(())
            })?;
        }
        blocked.finish()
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
        let mut blocked = Blocked::default();
        let actual = firewall::walk(&self.root, true, &mut blocked)?;
        let mut changed = actual.len() != expected.len();
        for path in actual {
            match firewall::read(&self.root, &path) {
                Ok(Some(content)) => {
                    changed |= expected.get(&path) != Some(&firewall::blob(content.as_bytes()))
                }
                Ok(None) => changed = true,
                Err(error) => blocked.collect(error)?,
            }
        }
        blocked.finish()?;
        if changed {
            return Err(Error::RevisionConflict);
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
            let text = text?;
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

/// Nothing identifying a skipped file leaves the import scan.
#[derive(Default)]
pub(in crate::home_repo) struct Skipped {
    pub large: usize,
    pub other: usize,
    pub unsafe_file: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_rejections_never_reach_the_blob_reader_or_expose_unsafe_names() {
        let oid = "a".repeat(40);
        let mut data = format!(
            "100644 blob {oid} 1\tvalid.md\0\
             120000 blob {oid} 12\tlink.md\0\
             160000 commit {oid} -\tmodule\0\
             100755 blob {oid} 2\ttoken=fixture-private.md\0"
        )
        .into_bytes();
        data.extend_from_slice(b"100644 blob oid 1\tbad\xff.md\0");
        let mut blocked = Blocked::default();
        let admitted = parse_tree(&data, &mut blocked).unwrap();
        assert_eq!(admitted, Tree::from([("valid.md".into(), oid)]));
        assert_eq!(
            serde_json::json!(blocked),
            serde_json::json!({"total":4, "files":[
                {"path":"link.md","reason":"symlink"},
                {"path":"module","reason":"unsupported"},
                {"path":"…","reason":"unsupported"},
                {"path":"…","reason":"invalid_path"}
            ]})
        );
        assert!(!format!("{blocked:?}").contains("fixture-private"));
        for malformed in [b"partial".as_slice(), b"\0", b"\0\0"] {
            assert_eq!(parse_tree(malformed, &mut blocked), Err(Error::InvalidPath));
        }
    }

    #[test]
    fn portable_tree_rejects_case_aliases_and_parent_file_collisions_in_either_order() {
        let entry = |path: &str| format!("100644 blob {} 1\t{path}\0", "a".repeat(40));
        let check = |data: String| {
            let mut blocked = Blocked::default();
            parse_tree(data.as_bytes(), &mut blocked)?;
            blocked.finish()
        };
        assert!(check(entry("Docs/a.md") + &entry("Docs/b.md")).is_ok());
        for (a, b) in [
            ("Docs/a.md", "docs/b.md"),
            ("Notes.md", "notes.md/draft.md"),
            ("docs/notes.md", "docs/NOTES.MD"),
            ("한글.md", "한글.md"),
        ] {
            for (first, second) in [(a, b), (b, a)] {
                let error = check(entry(first) + &entry(second)).unwrap_err();
                assert_eq!(error.code(), "invalid_path");
                assert_eq!(
                    serde_json::json!(error.blocked())["files"][0]["reason"],
                    "collision"
                );
            }
        }
    }
}
