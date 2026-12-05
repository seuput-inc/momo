//! What `build.rs` embeds of the built-in skills folder, and what it refuses: only real files and folders inside the
//! checkout, never a link, so `momo skills get` cannot serve a file from elsewhere on the machine that built it.
//! `build.rs` includes this file and embeds exactly what `collect` returns; the binary compiles it only for its tests.
//! `scripts/build-native.ts` refuses the same entries when it fingerprints the folder.

use std::path::{Path, PathBuf};

/// One topic to embed: its folder, its `SKILL.md`, and its `references/` folder and `*.md` files (name, file).
pub struct Topic {
    pub name: String,
    pub dir: PathBuf,
    pub skill: PathBuf,
    pub references_dir: Option<PathBuf>,
    pub references: Vec<(String, PathBuf)>,
}

fn is_link(path: &Path) -> Result<bool, String> {
    std::fs::symlink_metadata(path)
        .map(|meta| meta.file_type().is_symlink())
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// `checkout/<parts…>`, the skills folder, when every folder from the checkout down to it is a real one (no link)
/// and it resolves inside the checkout. The path is returned as joined, not canonical (Cargo's dep-info and
/// `scripts/build-native.ts` match it as written).
pub fn skills_root(checkout: &Path, parts: &[&str]) -> Result<PathBuf, String> {
    let mut at = checkout.to_path_buf();
    for part in parts {
        at.push(part);
        if is_link(&at)? {
            return Err(format!(
                "{} is a symbolic link; the built-in skills must be the checkout's own folder",
                at.display()
            ));
        }
    }
    if !at.is_dir() {
        return Err(format!("{} is missing", at.display()));
    }
    inside(checkout, &at)?;
    Ok(at)
}

fn inside(root: &Path, entry: &Path) -> Result<(), String> {
    let real_root = root
        .canonicalize()
        .map_err(|e| format!("{}: {e}", root.display()))?;
    let real = entry
        .canonicalize()
        .map_err(|e| format!("{}: {e}", entry.display()))?;
    if real == real_root || !real.starts_with(&real_root) {
        return Err(format!(
            "{} resolves outside {}",
            entry.display(),
            root.display()
        ));
    }
    Ok(())
}

/// `entry` (a path under `root`) as `build.rs` may read it, or why not: no link, and inside `root`.
pub fn checked(root: &Path, entry: &Path) -> Result<(), String> {
    if is_link(entry)? {
        return Err(format!(
            "{} is a symbolic link; the built-in skills hold only real files",
            entry.display()
        ));
    }
    inside(root, entry)
}

/// `dir`'s entries in order, each checked.
fn entries(root: &Path, dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        entries.push(entry.map_err(|e| format!("{}: {e}", dir.display()))?.path());
    }
    entries.sort();
    for entry in &entries {
        checked(root, entry)?;
    }
    Ok(entries)
}

/// Every topic of the skills folder `root` (from `skills_root`) with each file `build.rs` reads, every one of them
/// checked: the topic folder, `SKILL.md`, `references/` and each reference.
pub fn collect(root: &Path) -> Result<Vec<Topic>, String> {
    let mut topics = Vec::new();
    for dir in entries(root, root)? {
        let skill = dir.join("SKILL.md");
        if std::fs::symlink_metadata(&skill).is_err() {
            continue;
        }
        checked(root, &skill)?;
        if !skill.is_file() {
            continue;
        }
        let name = dir
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| format!("{}: a topic name is UTF-8", dir.display()))?
            .to_owned();
        let folder = dir.join("references");
        let mut references = Vec::new();
        let mut references_dir = None;
        if std::fs::symlink_metadata(&folder).is_ok() {
            checked(root, &folder)?;
            if folder.is_dir() {
                for file in entries(root, &folder)? {
                    if file.extension().and_then(|e| e.to_str()) != Some("md") {
                        continue;
                    }
                    let reference = file
                        .file_stem()
                        .and_then(|n| n.to_str())
                        .ok_or_else(|| format!("{}: a reference name is UTF-8", file.display()))?
                        .to_owned();
                    references.push((reference, file));
                }
                references_dir = Some(folder);
            }
        }
        topics.push(Topic {
            name,
            dir,
            skill,
            references_dir,
            references,
        });
    }
    Ok(topics)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const PARTS: &[&str] = &["resources", "momo-builtin", "skills"];

    /// A link at `link` to the folder `target`, or false where this account may not make one (Windows without
    /// Developer Mode; `scripts/build-native.test.ts` covers a junction there, which needs no right).
    fn link_folder(target: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        return std::os::unix::fs::symlink(target, link).is_ok();
        #[cfg(windows)]
        return std::os::windows::fs::symlink_dir(target, link).is_ok();
    }

    fn link_file(target: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        return std::os::unix::fs::symlink(target, link).is_ok();
        #[cfg(windows)]
        return std::os::windows::fs::symlink_file(target, link).is_ok();
    }

    /// A checkout with one topic (SKILL.md and a reference) and a folder outside it.
    fn checkout(name: &str) -> (PathBuf, PathBuf, PathBuf) {
        let base =
            std::env::temp_dir().join(format!("momo-skill-files-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let checkout = base.join("checkout");
        let topic = PARTS
            .iter()
            .fold(checkout.clone(), |at, part| at.join(part))
            .join("momo");
        fs::create_dir_all(topic.join("references")).unwrap();
        fs::write(topic.join("SKILL.md"), "real").unwrap();
        fs::write(topic.join("references").join("cli.md"), "real").unwrap();
        let outside = base.join("outside");
        fs::create_dir_all(outside.join("momo")).unwrap();
        fs::write(outside.join("momo").join("SKILL.md"), "secret").unwrap();
        (base, checkout, outside)
    }

    fn cleanup<T>(base: &Path, result: std::thread::Result<T>) {
        let _ = fs::remove_dir_all(base);
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    }

    #[test]
    fn real_files_inside_the_checkout_are_collected() {
        let (base, checkout, _) = checkout("real");
        let result = std::panic::catch_unwind(|| {
            let root = skills_root(&checkout, PARTS).unwrap();
            let topics = collect(&root).unwrap();
            assert_eq!(topics.len(), 1);
            assert_eq!(topics[0].name, "momo");
            assert_eq!(topics[0].references.len(), 1);
            assert_eq!(topics[0].references[0].0, "cli");
            assert_eq!(topics[0].dir, root.join("momo"));
            assert_eq!(topics[0].skill, root.join("momo").join("SKILL.md"));
            assert_eq!(
                topics[0].references_dir,
                Some(root.join("momo").join("references"))
            );
            // A path that walks out of the folder is refused.
            let escaped = checked(&root, &root.join("..").join("..").join("..").join(".."));
            assert!(escaped.unwrap_err().contains("resolves outside"));
        });
        cleanup(&base, result);
    }

    #[test]
    fn a_skills_folder_that_is_a_link_out_of_the_checkout_is_refused() {
        let (base, checkout, outside) = checkout("root");
        let result = std::panic::catch_unwind(|| {
            let builtin = checkout.join("resources").join("momo-builtin");
            let skills = builtin.join("skills");
            fs::remove_dir_all(&skills).unwrap();
            if !link_folder(&outside, &skills) {
                return;
            }
            let refused = skills_root(&checkout, PARTS).err().unwrap();
            assert!(refused.contains("symbolic link"), "{refused}");
            // So is a link higher up, between the checkout and the skills folder.
            remove_link(&skills);
            fs::remove_dir_all(&builtin).unwrap();
            fs::create_dir_all(outside.join("skills")).unwrap();
            assert!(link_folder(&outside, &builtin));
            assert!(skills_root(&checkout, PARTS).is_err());
            remove_link(&builtin);
        });
        cleanup(&base, result);
    }

    #[test]
    fn a_linked_topic_skill_or_reference_is_refused() {
        let (base, checkout, outside) = checkout("entries");
        let result = std::panic::catch_unwind(|| {
            let root = skills_root(&checkout, PARTS).unwrap();
            // A SKILL.md that links to a file elsewhere.
            let skill = root.join("momo").join("SKILL.md");
            fs::rename(&skill, root.join("momo").join("real.txt")).unwrap();
            if link_file(&outside.join("momo").join("SKILL.md"), &skill) {
                assert!(collect(&root).err().unwrap().contains("symbolic link"));
                fs::remove_file(&skill).unwrap();
            }
            fs::rename(root.join("momo").join("real.txt"), &skill).unwrap();
            // A topic folder that links elsewhere.
            if link_folder(&outside.join("momo"), &root.join("elsewhere")) {
                assert!(collect(&root).err().unwrap().contains("symbolic link"));
                remove_link(&root.join("elsewhere"));
            }
            // A references folder that links elsewhere.
            let references = root.join("momo").join("references");
            fs::remove_dir_all(&references).unwrap();
            if link_folder(&outside.join("momo"), &references) {
                assert!(collect(&root).err().unwrap().contains("symbolic link"));
                remove_link(&references);
            }
        });
        cleanup(&base, result);
    }

    fn remove_link(link: &Path) {
        // A folder link (junction) is removed as a folder on Windows, as a file elsewhere; neither touches its target.
        if fs::remove_dir(link).is_err() {
            fs::remove_file(link).unwrap();
        }
    }
}
