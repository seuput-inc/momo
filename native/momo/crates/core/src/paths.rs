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
    let canonical = root.file_name().is_some_and(|name| name == BOTS[1])
        && root
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|name| name == BOTS[0]);
    if canonical && let Some(home) = root.parent().and_then(Path::parent) {
        roots.push(legacy_bots_root(home));
    }
    roots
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
