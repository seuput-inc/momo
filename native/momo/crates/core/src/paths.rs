//! Momo's own folders, in one place. Main mirrors the names it needs before the core answers
//! (`src/main/momo-paths.ts`, `src/shared/momo-paths.ts`); this file is their source.
//!
//! - Bots: `~/.momo/bots/<slug>` (`%USERPROFILE%\.momo\bots\<slug>`). A bot made before this layout stays in
//!   `~/.omp/bots/<slug>`: both are managed bots folders (moved on rename, cleaned on delete, its chats grouped under
//!   it), and every new bot goes to `~/.momo/bots`.
//! - A bot's own skills: `<bot>/skills/<name>/SKILL.md`, whatever runtime its chats run on. `<bot>/.omp/skills` of an
//!   older bot is still read.
//! - Chats without a project: `~/momo/chats`. Sessions an older Momo started in `~/.omp/work` are chats too, and that
//!   folder is never made again.
//! - The bridge's per-spawn socket or pipe: `momo-bridge-<pid>-<hex>`.
//!
//! `~/.omp/agent` stays only the external omp runtime's own folder (main's `agentDir()`), never Momo's.

use std::path::{Path, PathBuf};

/// The bots folder below the home folder.
const BOTS: [&str; 2] = [".momo", "bots"];
/// The bots folder an older Momo made bots in.
const LEGACY_BOTS: [&str; 2] = [".omp", "bots"];
/// The projectless chats folder below the home folder.
const CHATS: [&str; 2] = ["momo", "chats"];
/// A bot's own skills folder below its folder.
pub const BOT_SKILLS: &str = "skills";
/// Where an older Momo wrote a bot's skills, below its folder.
const LEGACY_BOT_SKILLS: [&str; 2] = [".omp", "skills"];
/// The bridge endpoint's name prefix (a unix socket path stays under macOS's 104 bytes).
pub const BRIDGE_PREFIX: &str = "momo-bridge";
/// The `prefs.json` key holding the approval mode of chats on a backend other than omp.
pub const APPROVAL_MODE_PREF: &str = "agentApprovalMode";

fn below(base: &Path, parts: &[&str]) -> PathBuf {
    parts
        .iter()
        .fold(base.to_path_buf(), |path, part| path.join(part))
}

/// `~/.momo/bots`: where a new bot's folder goes.
pub fn bots_root(home: &Path) -> PathBuf {
    below(home, &BOTS)
}

/// `~/.omp/bots`: where an older Momo made bots.
pub fn legacy_bots_root(home: &Path) -> PathBuf {
    below(home, &LEGACY_BOTS)
}

/// The bots folders a bots root manages: the root itself, and beside the canonical `<home>/.momo/bots` the legacy
/// `<home>/.omp/bots`. Any other root (a test's, an older host's `~/.omp/bots`) is the only one.
pub fn managed_bot_roots(root: &Path) -> Vec<PathBuf> {
    let mut roots = vec![root.to_path_buf()];
    if let (home, parts) = bots_root_chain(root)
        && parts == BOTS
    {
        roots.push(legacy_bots_root(home));
    }
    roots
}

/// The home folder and the parts below it naming a managed bots root (`<home>/.momo/bots`, `<home>/.omp/bots`); any
/// other root (a test's, a host-named one) is its own base with no parts.
fn bots_root_chain(root: &Path) -> (&Path, &'static [&'static str]) {
    let named = |parts: &'static [&'static str; 2]| {
        root.file_name().is_some_and(|name| name == parts[1])
            && root
                .parent()
                .and_then(Path::file_name)
                .is_some_and(|name| name == parts[0])
    };
    for parts in [&BOTS, &LEGACY_BOTS] {
        if named(parts)
            && let Some(home) = root.parent().and_then(Path::parent)
        {
            return (home, parts);
        }
    }
    (root, &[])
}

/// `path` is a real folder: not a link, a junction or another reparse point.
fn real_folder(path: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if crate::fs::disk::linked(&meta) => {
            Err(format!("{} is a link to another folder", path.display()))
        }
        Ok(meta) if meta.is_dir() => Ok(()),
        Ok(_) => Err(format!("{} is not a folder", path.display())),
        Err(error) => Err(format!("{} cannot be read: {error}", path.display())),
    }
}

/// Every folder from the home folder down to the managed bots root `root` is a real one, so nothing Momo makes, moves
/// or deletes there is led through a link elsewhere. An `Err` says which one is not; a caller fails closed on it.
pub fn real_bots_root(root: &Path) -> Result<(), String> {
    let (base, parts) = bots_root_chain(root);
    real_folder(base)?;
    let mut at = base.to_path_buf();
    for part in parts {
        at.push(part);
        real_folder(&at)?;
    }
    Ok(())
}

/// Makes the managed bots root `root`, one real folder at a time below the home folder (never through a link), and
/// checks every one as `real_bots_root` does.
pub fn make_real_bots_root(root: &Path) -> Result<(), String> {
    let (base, parts) = bots_root_chain(root);
    if parts.is_empty() {
        std::fs::create_dir_all(base)
            .map_err(|error| format!("Could not make {}: {error}", base.display()))?;
    }
    real_folder(base)?;
    let mut at = base.to_path_buf();
    for part in parts {
        at.push(part);
        match std::fs::create_dir(&at) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(format!("Could not make {}: {error}", at.display())),
        }
        real_folder(&at)?;
    }
    Ok(())
}

/// `path` without trailing separators (a root keeps its own): `lstat` of `link/` would follow the link.
pub fn without_trailing_separators(path: &Path) -> PathBuf {
    path.components().collect()
}

/// Whether two parts of a path name one folder: on macOS and Windows, whose disks ignore case, whatever their case.
fn same_part(a: std::path::Component, b: std::path::Component) -> bool {
    #[cfg(any(target_os = "macos", windows))]
    {
        a.as_os_str().to_string_lossy().to_lowercase()
            == b.as_os_str().to_string_lossy().to_lowercase()
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        a == b
    }
}

/// `path` below `base`, part by part as `same_part` compares them; None when `path` is not inside `base`.
fn below_folder(path: &Path, base: &Path) -> Option<PathBuf> {
    let mut rest = path.components();
    for part in base.components() {
        if !rest.next().is_some_and(|own| same_part(own, part)) {
            return None;
        }
    }
    Some(rest.as_path().to_path_buf())
}

/// Whether the bot folder `folder` sits in one of the bots folders `root` manages (by its path) and some folder from the
/// home folder down to it is a link, a junction or no folder: its chats' folder may then lead into any project, so a
/// session is never its chat by working there. A part not made yet stops the walk; a folder outside the managed bots
/// folders (one the owner picked) is never such a one.
pub fn bot_folder_through_link(root: &Path, folder: &Path) -> bool {
    managed_bot_roots(root).iter().any(|managed| {
        let Some(rest) = below_folder(folder, managed) else {
            return false;
        };
        let (base, parts) = bots_root_chain(managed);
        let mut at = base.to_path_buf();
        let below = parts
            .iter()
            .map(std::ffi::OsStr::new)
            .chain(rest.iter())
            .map(Some);
        for part in std::iter::once(None).chain(below) {
            if let Some(part) = part {
                at.push(part);
            }
            match std::fs::symlink_metadata(&at) {
                Ok(meta) if crate::fs::disk::linked(&meta) || !meta.is_dir() => return true,
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return false,
                Err(_) => return true,
            }
        }
        false
    })
}

/// `~/momo/chats`: the workspace of chats without a project.
pub fn chats_dir(home: &Path) -> PathBuf {
    below(home, &CHATS)
}

/// A bot's own skills folder, `<bot>/skills`.
pub fn bot_skills_dir(folder: &Path) -> PathBuf {
    folder.join(BOT_SKILLS)
}

/// The skills folders a bot's skills are read from, the canonical one first, then an older bot's `.omp/skills`.
pub fn bot_skill_dirs(folder: &Path) -> [PathBuf; 2] {
    [bot_skills_dir(folder), below(folder, &LEGACY_BOT_SKILLS)]
}

/// The bridge endpoint's name for a spawn of process `pid`, `suffix` its random hex.
pub fn bridge_name(pid: u32, suffix: &str) -> String {
    format!("{BRIDGE_PREFIX}-{pid}-{suffix}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_bots_and_chats_live_under_momo_roots() {
        let home = Path::new("/home/ada");
        assert_eq!(bots_root(home), Path::new("/home/ada/.momo/bots"));
        assert_eq!(chats_dir(home), Path::new("/home/ada/momo/chats"));
        assert_eq!(
            bot_skills_dir(&bots_root(home).join("rex")),
            Path::new("/home/ada/.momo/bots/rex/skills")
        );
    }

    #[test]
    fn the_canonical_root_also_manages_the_legacy_one() {
        let home = Path::new("/home/ada");
        assert_eq!(
            managed_bot_roots(&bots_root(home)),
            vec![bots_root(home), legacy_bots_root(home)]
        );
        // An older host's root, or any other, manages only itself.
        assert_eq!(
            managed_bot_roots(&legacy_bots_root(home)),
            vec![legacy_bots_root(home)]
        );
        assert_eq!(
            managed_bot_roots(Path::new("/tmp/x/bots")),
            vec![PathBuf::from("/tmp/x/bots")]
        );
    }

    #[test]
    fn a_bots_root_is_real_only_with_no_link_from_the_home_folder_down() {
        let home = std::env::temp_dir().join(format!("momo-paths-root-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let root = bots_root(&home);
        assert!(
            real_bots_root(&root).is_err(),
            "a missing root is not verified"
        );
        make_real_bots_root(&root).unwrap();
        assert_eq!(real_bots_root(&root), Ok(()));
        // `~/.omp` a link to a folder elsewhere: its bots root is never managed nor made.
        let elsewhere = home.join("elsewhere");
        std::fs::create_dir_all(elsewhere.join("bots")).unwrap();
        if crate::fs::disk::test_symlink(&elsewhere, &home.join(".omp")) {
            let legacy = legacy_bots_root(&home);
            assert!(real_bots_root(&legacy).unwrap_err().contains("is a link"));
            assert!(
                make_real_bots_root(&legacy)
                    .unwrap_err()
                    .contains("is a link")
            );
            assert!(bot_folder_through_link(&root, &legacy.join("old")));
        }
        let canonical_bot = root.join("rex");
        std::fs::create_dir_all(&canonical_bot).unwrap();
        assert!(!bot_folder_through_link(&root, &canonical_bot));
        assert!(!bot_folder_through_link(&root, &root.join("not-made-yet")));
        // A folder the owner picked outside the bots folders is theirs, links or not.
        assert!(!bot_folder_through_link(&root, &elsewhere));
        if crate::fs::disk::test_symlink(&elsewhere, &root.join("linked")) {
            let linked = root.join("linked");
            assert!(bot_folder_through_link(&root, &linked));
            // A trailing separator names the same folder.
            let slash = PathBuf::from(format!("{}{}", linked.display(), std::path::MAIN_SEPARATOR));
            assert!(bot_folder_through_link(&root, &slash));
            // macOS and Windows disks ignore case: `.Momo/Bots` or another spelling of home is the same folder.
            #[cfg(any(target_os = "macos", windows))]
            {
                let mixed = home.join(".Momo").join("Bots").join("LINKED");
                assert!(bot_folder_through_link(&root, &mixed));
                let upper = PathBuf::from(linked.to_string_lossy().to_uppercase());
                assert!(bot_folder_through_link(&root, &upper));
            }
        }
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn trailing_separators_go_and_a_root_stays() {
        assert_eq!(
            without_trailing_separators(Path::new("/a/b/")),
            Path::new("/a/b")
        );
        assert_eq!(
            without_trailing_separators(Path::new("/a/b//")),
            Path::new("/a/b")
        );
        assert_eq!(without_trailing_separators(Path::new("/")), Path::new("/"));
        #[cfg(windows)]
        assert_eq!(
            without_trailing_separators(Path::new("C:\\Users\\ada\\")),
            Path::new("C:\\Users\\ada")
        );
    }

    #[test]
    fn skills_read_the_canonical_folder_first_then_the_legacy_one() {
        let [first, second] = bot_skill_dirs(Path::new("/b"));
        assert_eq!(first, Path::new("/b/skills"));
        assert_eq!(second, Path::new("/b/.omp/skills"));
    }

    #[test]
    fn the_bridge_name_is_momo_s_and_short() {
        let name = bridge_name(4_294_967_295, "deadbeef");
        assert_eq!(name, "momo-bridge-4294967295-deadbeef");
        // `/var/folders/xx/<28>/T/` is about 49 bytes on macOS; with the name and `.sock` the path stays under 104.
        assert!(49 + name.len() + ".sock".len() < 104);
    }
}
