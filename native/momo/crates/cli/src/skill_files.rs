//! Which entries of the built-in skills folder `build.rs` may embed: real files and folders inside it, never a link,
//! so `momo skills get` cannot serve a file from elsewhere on the machine that built it. `build.rs` includes this file;
//! the binary compiles it only for its tests. `scripts/build-native.ts` refuses the same entries.

use std::path::Path;

/// `entry` (a path `read_dir` gave under `root`) as `build.rs` may embed it, or why not.
pub fn checked(root: &Path, entry: &Path) -> Result<(), String> {
    let meta = std::fs::symlink_metadata(entry).map_err(|e| format!("{}: {e}", entry.display()))?;
    if meta.file_type().is_symlink() {
        return Err(format!(
            "{} is a symbolic link; the built-in skills hold only real files",
            entry.display()
        ));
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn only_real_entries_inside_the_skills_folder_are_embedded() {
        let base = std::env::temp_dir().join(format!("momo-skill-files-{}", std::process::id()));
        let root = base.join("skills");
        let outside = base.join("outside");
        fs::create_dir_all(root.join("momo")).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(root.join("momo").join("SKILL.md"), "real").unwrap();
        fs::write(outside.join("SKILL.md"), "secret").unwrap();
        let result = std::panic::catch_unwind(|| {
            assert_eq!(checked(&root, &root.join("momo")), Ok(()));
            assert_eq!(checked(&root, &root.join("momo").join("SKILL.md")), Ok(()));
            // A path that walks out of the folder.
            let escaped = checked(&root, &root.join("..").join("outside").join("SKILL.md"));
            assert!(escaped.unwrap_err().contains("resolves outside"));
            // A link to a file elsewhere (Windows may refuse to make one without the right to).
            let link = root.join("momo").join("linked.md");
            #[cfg(unix)]
            let made = std::os::unix::fs::symlink(outside.join("SKILL.md"), &link);
            #[cfg(windows)]
            let made = std::os::windows::fs::symlink_file(outside.join("SKILL.md"), &link);
            if made.is_ok() {
                assert!(checked(&root, &link).unwrap_err().contains("symbolic link"));
            }
        });
        let _ = fs::remove_dir_all(&base);
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    }
}
