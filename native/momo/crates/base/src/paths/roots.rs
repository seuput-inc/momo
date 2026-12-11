//! Momo's own roots under its home folder: the part of `paths.rs` main reads synchronously while it constructs its
//! services. The Tauri shell compiles this file too (`node_host.rs`) and hands main the roots as its `momoPaths`
//! launch fact, so the names have one source.

use std::path::{Path, PathBuf};

/// The bots folder below the home folder.
pub(crate) const BOTS: [&str; 2] = [".momo", "bots"];
/// The worktrees folder below the home folder.
const WORKSPACES: [&str; 2] = ["momo", "workspaces"];
/// Where an older Momo's worktrees went (stock omp's default `worktree.base`), below the home folder.
const LEGACY_WORKTREES: [&str; 2] = [".omp", "wt"];

pub(crate) fn below(base: &Path, parts: &[&str]) -> PathBuf {
    parts
        .iter()
        .fold(base.to_path_buf(), |path, part| path.join(part))
}

/// The home folder Momo's own folders go under: the person's, or an end-to-end run's own (`MOMO_TEST_MOMO_HOME`,
/// e2e/harness.ts), so a test app never makes or changes the person's `~/momo` or `~/.momo`.
pub fn momo_home() -> PathBuf {
    momo_home_from(std::env::var_os("MOMO_TEST_MOMO_HOME"), || {
        std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .filter(|home| !home.is_empty())
            .map(PathBuf::from)
            .or_else(std::env::home_dir)
    })
}

fn momo_home_from(
    test_home: Option<std::ffi::OsString>,
    home: impl FnOnce() -> Option<PathBuf>,
) -> PathBuf {
    match test_home.filter(|dir| !dir.is_empty()) {
        Some(dir) => dir.into(),
        None => home().unwrap_or_default(),
    }
}

/// The roots main reads synchronously while it constructs its services, under `home`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MomoRoots {
    pub home: PathBuf,
    pub bots: PathBuf,
    pub workspaces: PathBuf,
    pub legacy_worktrees: PathBuf,
}

pub fn momo_roots(home: &Path) -> MomoRoots {
    MomoRoots {
        home: home.to_path_buf(),
        bots: bots_root(home),
        workspaces: workspaces_root(home),
        legacy_worktrees: legacy_worktrees_root(home),
    }
}

/// `~/.momo/bots`: where a new bot's folder goes.
pub fn bots_root(home: &Path) -> PathBuf {
    below(home, &BOTS)
}

/// `~/momo/workspaces`: where Momo's worktrees go, one folder per repository.
pub fn workspaces_root(home: &Path) -> PathBuf {
    below(home, &WORKSPACES)
}

/// `~/.omp/wt`: where an older Momo's worktrees are (`gui-<name>-<hash7>`).
pub fn legacy_worktrees_root(home: &Path) -> PathBuf {
    below(home, &LEGACY_WORKTREES)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_momo_home_is_a_test_runs_own_or_the_persons() {
        let own = "e2e home/🦊";
        assert_eq!(
            momo_home_from(Some(own.into()), || panic!("unused home")),
            PathBuf::from(own)
        );
        for test_home in [None, Some("".into())] {
            assert_eq!(
                momo_home_from(test_home, || Some("/home/ada".into())),
                PathBuf::from("/home/ada")
            );
        }
        let roots = momo_roots(Path::new("/home/ada"));
        assert_eq!(roots.bots, Path::new("/home/ada/.momo/bots"));
        assert_eq!(roots.workspaces, Path::new("/home/ada/momo/workspaces"));
        assert_eq!(roots.legacy_worktrees, Path::new("/home/ada/.omp/wt"));
    }
}
