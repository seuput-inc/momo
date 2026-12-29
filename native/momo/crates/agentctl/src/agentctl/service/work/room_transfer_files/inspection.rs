//! Inspect only the portable bot-owned namespaces. Never traverse a user project
//! looking for other files. Diagnostics contain labels, relative paths and fixed reasons.
use super::*;

struct Scan<'a> {
    folder: &'a Path,
    bot: &'a str,
    issues: &'a mut Vec<String>,
    files: BTreeMap<String, String>,
    origins: BTreeMap<String, (String, String)>,
    left: usize,
}

fn safe(label: &str) -> String {
    if super::super::bot_package::secret_like(label) || crate::redact::secret_like(label) != label {
        return "[redacted]".into();
    }
    label
        .chars()
        .map(|c| if c.is_control() { '�' } else { c })
        .collect()
}

impl Scan<'_> {
    fn issue(&mut self, path: &str, reason: &str) {
        self.issues
            .push(format!("{} · {} · {reason}", safe(self.bot), safe(path)));
    }

    fn children(&mut self, rel: &str) -> Vec<String> {
        let entries = match bot_files::inside_dir(self.folder, rel).map(fs::read_dir) {
            Ok(Ok(entries)) => entries,
            Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => return vec![],
            _ => {
                self.issue(rel, "Unreadable, linked or unsupported folder");
                return vec![];
            }
        };
        let mut paths = Vec::new();
        for entry in entries {
            let Ok(entry) = entry else {
                self.issue(rel, "Unreadable entry");
                continue;
            };
            let name = entry.file_name();
            let path = format!("{rel}/{}", name.to_string_lossy());
            if name.to_str().is_none() || name.to_string_lossy().contains('\\') {
                self.issue(&path, "Unsupported filename");
            } else {
                paths.push(path);
            }
        }
        paths.sort();
        paths
    }

    fn include(&mut self, source: &str, target: &str, optional: bool) {
        let bytes = match read(self.folder, source, bot_files::FILE_MAX) {
            Ok(Some(bytes)) => bytes,
            Ok(None) if optional => return,
            _ => {
                self.issue(source, "Missing, linked, oversized or unreadable file");
                return;
            }
        };
        let Ok(text) = String::from_utf8(bytes) else {
            self.issue(source, "Unsupported encoding");
            return;
        };
        if text.contains('\0') {
            self.issue(source, "Unsupported binary file");
            return;
        }
        if super::super::bot_package::secret_like(&text)
            || check_content(source, text.as_bytes(), true).is_err()
        {
            self.issue(source, "Possible credentials");
            return;
        }
        let key = crate::paths::nfc(target).to_lowercase();
        if let Some((old, original)) = self.origins.get(&key) {
            if old != target || self.files.get(old) != Some(&text) {
                let original = original.clone();
                self.issue(&original, "Conflicting file with the same name");
                self.issue(source, "Conflicting file with the same name");
            }
            return;
        }
        let Some(left) = self.left.checked_sub(text.len()) else {
            self.issue(source, "Transfer size limit exceeded");
            return;
        };
        self.left = left;
        self.origins
            .insert(key, (target.to_owned(), source.to_owned()));
        self.files.insert(target.to_owned(), text);
    }

    fn unsupported(&mut self, root: String, reason: &str) {
        let mut pending = vec![root];
        while let Some(path) = pending.pop() {
            if fs::symlink_metadata(self.folder.join(&path))
                .is_ok_and(|m| m.is_dir() && !crate::fs::disk::linked(&m))
            {
                let entries = self.children(&path);
                if !entries.is_empty() {
                    pending.extend(entries);
                    continue;
                }
            }
            self.issue(&path, reason);
        }
    }

    fn skills(&mut self, rel: &str) {
        for dir in self.children(rel) {
            let name = &dir[rel.len() + 1..];
            if !portable(name) || bot_files::inside_dir(self.folder, &dir).is_err() {
                self.unsupported(dir, "Unsupported skill entry");
                continue;
            }
            let main = format!("{dir}/SKILL.md");
            for part in self.children(&dir) {
                if part != main {
                    self.unsupported(part, "Additional skill file");
                }
            }
            self.include(&main, &format!("skills/{name}/SKILL.md"), false);
        }
    }
}

pub(in super::super) fn inspect_files(
    folder: &Path,
    bot: &str,
    issues: &mut Vec<String>,
) -> BTreeMap<String, String> {
    let mut scan = Scan {
        folder,
        bot,
        issues,
        files: BTreeMap::new(),
        origins: BTreeMap::new(),
        left: MAX_BYTES,
    };
    if !bot_files::real_bot_folder(folder) {
        scan.issue(".", "Missing or linked bot folder");
        return scan.files;
    }
    scan.include("SOUL.md", "SOUL.md", true);
    for root in crate::paths::bot_skill_dirs(folder) {
        let Ok(rel) = root.strip_prefix(folder) else {
            scan.issue("skills", "Invalid skills root");
            continue;
        };
        scan.skills(&rel.to_string_lossy().replace('\\', "/"));
    }
    let identity = std::mem::take(&mut scan.files);
    scan.left = MAX_BYTES;
    scan.include(MEMORY_FILE, MEMORY_FILE, true);
    for dir in ["memory", "memory/history"] {
        for path in scan.children(dir) {
            if path == "memory/history" {
                continue;
            }
            if memory_path(&path) {
                scan.include(&path, &path, false);
            } else {
                scan.unsupported(path, "Unsupported memory file");
            }
        }
    }
    identity
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_skill_in_two_roots_never_silently_replaces_a_version() {
        let temp = tempfile::tempdir().unwrap();
        let mut issues = vec![];
        let mut scan = Scan {
            folder: temp.path(),
            bot: "sample",
            issues: &mut issues,
            files: BTreeMap::new(),
            origins: BTreeMap::new(),
            left: MAX_BYTES,
        };
        for root in ["first", "second"] {
            let dir = temp.path().join(root).join("same");
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("SKILL.md"), "one").unwrap();
            scan.skills(root);
        }
        assert!(scan.issues.is_empty());
        assert_eq!(scan.files.len(), 1);
        fs::write(temp.path().join("second/same/SKILL.md"), "two").unwrap();
        scan.skills("second");
        assert_eq!(scan.files["skills/same/SKILL.md"], "one");
        assert_eq!(scan.issues.len(), 2);
        assert!(scan.issues[0].contains("first/same/SKILL.md"));
        assert!(scan.issues[1].contains("second/same/SKILL.md"));
    }
}
