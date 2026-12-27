//! Compare local code with the version last verified for this document.
//! Input is untrusted Markdown. Never pass file names or symbols to a shell.
use super::super::learning::source_file;
use momo_base::{
    fs::{disk::linked, workspace},
    sha256_hex,
};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    path::Path,
};

const MAX_BYTES: u64 = 1024 * 1024;

fn read(root: &Path, relative: &str) -> Option<String> {
    if relative.starts_with(['/', '\\'])
        || relative.contains([':', '\\'])
        || relative
            .split('/')
            .any(|part| part.starts_with('.') || part.is_empty())
    {
        return None;
    }
    let file = source_file(relative, root)?;
    let mut full = root.to_owned();
    for component in file.split('/') {
        full.push(component);
        if linked(&fs::symlink_metadata(&full).ok()?) {
            return None;
        }
    }
    let (_, target) = workspace::confined(root.to_str()?, &json!(file)).ok()?;
    let meta = fs::symlink_metadata(&target).ok()?;
    if !meta.is_file() || linked(&meta) || meta.len() > MAX_BYTES {
        return None;
    }
    let mut data = String::new();
    fs::File::open(&target)
        .ok()?
        .take(MAX_BYTES + 1)
        .read_to_string(&mut data)
        .ok()?;
    (data.len() as u64 <= MAX_BYTES).then_some(data)
}

// Bare symbols have no path. Bound local discovery, ignore generated trees
// and conservatively request revalidation if a name cannot be resolved.
fn sources(root: &Path) -> Option<Vec<String>> {
    let mut pending = vec![root.to_owned()];
    let mut files = Vec::new();
    let mut remaining = 256usize;
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir).ok()? {
            remaining = remaining.checked_sub(1)?;
            let path = entry.ok()?.path();
            let name = path.file_name()?.to_str()?;
            if name.starts_with('.')
                || matches!(name, "target" | "node_modules" | "out" | "dist" | "build")
            {
                continue;
            }
            let meta = fs::symlink_metadata(&path).ok()?;
            if linked(&meta) {
                continue;
            }
            if meta.is_dir() {
                pending.push(path);
            } else if let Some(file) = source_file(path.strip_prefix(root).ok()?.to_str()?, root) {
                files.push(file);
                if files.len() > 64 {
                    return None;
                }
            }
        }
    }
    Some(files)
}

pub(super) fn fingerprint(root: &Path, scopes: &[String]) -> Option<String> {
    let mut files = Vec::new();
    let mut symbols = BTreeSet::new();
    for scope in scopes {
        if let Some(file) = scope.strip_prefix("file:") {
            files.push(file.to_owned());
        }
        if let Some(name) = scope.strip_prefix("symbol:") {
            let name = name.rsplit([':', '.']).next()?.trim_end_matches("()");
            if name.is_empty() || !name.chars().all(|c| c == '_' || c.is_alphanumeric()) {
                return None;
            }
            symbols.insert(name);
        }
    }
    let discovery = files.is_empty();
    if discovery {
        files = sources(root)?;
    }
    let mut matched = BTreeSet::new();
    let mut fingerprints = BTreeMap::new();
    for file in files {
        let source = read(root, &file)?;
        let mut include = !discovery;
        for word in source.split(|c: char| c != '_' && !c.is_alphanumeric()) {
            if symbols.contains(word) {
                matched.insert(word.to_owned());
                include = true;
            }
        }
        if include {
            fingerprints.insert(file, sha256_hex(source.as_bytes()));
        }
    }
    if matched.len() != symbols.len() || fingerprints.is_empty() {
        return None;
    }
    Some(sha256_hex(&serde_json::to_vec(&fingerprints).ok()?))
}
