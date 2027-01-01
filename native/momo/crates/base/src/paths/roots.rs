//! Momo's own roots under its home folder, including older linked checkouts.

use std::path::{Path, PathBuf};

use crate::private_profile;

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
/// e2e/harness.ts) or a private profile's, so neither makes or changes the person's `~/momo` or `~/.momo`.
pub fn momo_home() -> PathBuf {
    momo_home_from(std::env::var_os(private_profile::TEST_HOME_ENV), || {
        private_profile::host_home().or_else(std::env::home_dir)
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

pub fn default_workspaces_root(home: &Path) -> PathBuf {
    below(home, &WORKSPACES)
}

const WORKSPACES_HOME: &str = "MOMO_WORKSPACES_HOME";

fn workspace_override(home: &Path) -> Option<PathBuf> {
    // Only the real desktop home takes the override. Test and private profiles
    // never inherit ownership of the person's external checkouts.
    let base = std::env::var_os(WORKSPACES_HOME).filter(|s| !s.is_empty())?;
    (private_profile::home().is_none()
        && std::env::var_os(private_profile::TEST_HOME_ENV).is_none_or(|v| v.is_empty())
        && home == momo_home())
    .then(|| base.into())
}

/// Preserve the suffix that identifies worktrees in saved, remote and offline paths.
pub fn workspaces_root(home: &Path) -> PathBuf {
    default_workspaces_root(workspace_override(home).as_deref().unwrap_or(home))
}

/// Validate again on each use. A disconnected volume must never select another root.
pub fn checked_workspaces_root(home: &Path) -> Result<PathBuf, String> {
    let Some(base) = workspace_override(home) else {
        return Ok(default_workspaces_root(home));
    };
    let root = default_workspaces_root(&base);
    momo_checks::development::validate_directory(&root)
        .and_then(|()| std::fs::read_dir(&base).map(drop))
        .map_err(|e| format!("{WORKSPACES_HOME} ({}): {e}", base.display()))?;
    Ok(root)
}

/// `~/.omp/wt`: where an older Momo's worktrees are (`gui-<name>-<hash7>`).
pub fn legacy_worktrees_root(home: &Path) -> PathBuf {
    below(home, &LEGACY_WORKTREES)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_development_keeps_profiles_and_legacy_roots_at_home() {
        const CASE: &str = "MOMO_TEST_EXTERNAL_ROOTS";
        if let Some(dir) = std::env::var_os(CASE) {
            let home = momo_home();
            let roots = momo_roots(&home);
            assert_eq!(roots.bots, home.join(".momo/bots"));
            assert_eq!(roots.legacy_worktrees, home.join(".omp/wt"));
            let external = PathBuf::from(dir);
            assert_eq!(roots.workspaces, external.join("momo").join("workspaces"));
            assert_eq!(
                checked_workspaces_root(&home).is_ok(),
                std::env::var_os("MOMO_TEST_AVAILABLE").is_some()
            );
            assert_eq!(
                workspaces_root(&home.join("other")),
                home.join("other/momo/workspaces")
            );
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let external = PathBuf::from(crate::fs::disk::spelled(
            &dir.path().canonicalize().unwrap(),
        ))
        .join("external");
        let check = |available: bool| {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child
                .arg("external_development_keeps_profiles_and_legacy_roots_at_home")
                .env_remove(private_profile::TEST_HOME_ENV)
                .env_remove(private_profile::HOME_ENV)
                .env_remove("MOMO_TEST_AVAILABLE")
                .env(WORKSPACES_HOME, &external)
                .env(CASE, &external);
            if available {
                child.env("MOMO_TEST_AVAILABLE", "1");
            }
            assert!(child.status().unwrap().success());
        };
        check(false);
        assert!(!external.exists());
        std::fs::create_dir(&external).unwrap();
        check(true);
        assert!(!external.join("momo").exists());
        let elsewhere = dir.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        if crate::fs::disk::test_symlink(&elsewhere, &external.join("momo")) {
            check(false);
        }
    }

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
