//! A profile other than the person's own (`--user-data-dir`, `MOMO_DATA_DIR`, a test's `MOMO_TEST_USER_DATA_DIR`) never
//! shows the person's sign-ins, usage, sessions or memory. Its data folder alone does not see to that: omp's files,
//! the provider CLIs' folders and Momo's own `~/.momo` are looked up from the home folder and the environment.
//!
//! The desktop shell decides it once ([`PrivateProfile::of`]) and starts the core with [`PrivateProfile::environment`].
//! The core and what it starts read [`home`]. `HOME` itself never changes: tools keep the person's git, ssh and shell
//! setup (models-accounts › Momo's own accounts, never the host's). The shell compiles this file too, so it uses std
//! and `ambient_auth.rs` alone.

use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

use crate::ambient_auth::is_ambient_auth_env_key;

/// The home a private profile's sign-ins, omp files and Momo folders are looked up in. Only the shell sets it.
pub const HOME_ENV: &str = "MOMO_PRIVATE_HOME";
/// The home a launcher that isolates its app itself made for it (`e2e/fixture/shell-launch.ts` `testMomoHome`).
pub const TEST_HOME_ENV: &str = "MOMO_TEST_MOMO_HOME";

/// Folder selectors that point at one account's sign-in. A launcher inherits them from the Momo session it runs in.
const ACCOUNT_DIRS: [&str; 4] = [
    "CLAUDE_CONFIG_DIR",
    "CODEX_HOME",
    "ANTIGRAVITY_GEMINI_DIR",
    "OMP_AGENT_DIR",
];
const OS_HOME_ENV: &str = if cfg!(windows) { "USERPROFILE" } else { "HOME" };

fn folder(value: Option<OsString>) -> Option<PathBuf> {
    value.filter(|value| !value.is_empty()).map(PathBuf::from)
}

/// The home this private profile keeps to itself; none in the person's own profile.
pub fn home() -> Option<PathBuf> {
    folder(std::env::var_os(HOME_ENV))
}

/// The person's home folder, whatever the profile: where their tools are installed.
pub fn os_home() -> Option<PathBuf> {
    folder(std::env::var_os(OS_HOME_ENV))
}

/// Where this profile looks for the host's sign-ins, histories and other apps' data.
pub fn host_home() -> Option<PathBuf> {
    home().or_else(os_home)
}

/// A selected profile that is not the person's own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrivateProfile {
    home: PathBuf,
    /// The launcher named the home: what else it set for the app stays.
    launcher: bool,
}

impl PrivateProfile {
    /// None for the person's own profile, however it was named. `test_home` is [`TEST_HOME_ENV`]'s value.
    pub fn of(user_data: &Path, default: &Path, test_home: Option<OsString>) -> Option<Self> {
        let same = user_data == default
            || matches!((user_data.canonicalize(), default.canonicalize()), (Ok(a), Ok(b)) if a == b);
        if same {
            return None;
        }
        let test_home = folder(test_home);
        let launcher = test_home.is_some();
        let home = test_home.unwrap_or_else(|| user_data.to_path_buf());
        Some(Self {
            home: std::path::absolute(&home).unwrap_or(home),
            launcher,
        })
    }

    /// The launcher isolates the app itself, so it may also run services this computer has one of.
    pub fn launcher_isolates(&self) -> bool {
        self.launcher
    }

    /// omp's agent folder: the one a launcher that isolates the app names (`given`), else the profile's own.
    pub fn agent_dir(&self, given: Option<OsString>) -> PathBuf {
        folder(given)
            .filter(|_| self.launcher)
            .unwrap_or_else(|| self.home.join(".omp").join("agent"))
    }

    /// The core's environment: `inherited` without the person's sign-ins, omp's folders inside the profile and
    /// [`HOME_ENV`].
    pub fn environment(
        &self,
        inherited: impl IntoIterator<Item = (String, String)>,
    ) -> Vec<(String, String)> {
        let mut env: Vec<(String, String)> = inherited
            .into_iter()
            .filter(|(key, value)| {
                let is = |name: &&str| key.eq_ignore_ascii_case(name);
                if self.launcher {
                    // An empty folder reads as unset, which is the person's.
                    let unset =
                        value.is_empty() && ["PI_CODING_AGENT_DIR", "PI_CONFIG_DIR"].iter().any(is);
                    !unset && !ACCOUNT_DIRS.iter().any(is)
                } else {
                    !is_ambient_auth_env_key(key)
                }
            })
            .filter(|(key, _)| !key.eq_ignore_ascii_case(HOME_ENV))
            .collect();
        let get = |env: &[(String, String)], name: &str| {
            env.iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.clone())
        };
        let text = |path: PathBuf| path.to_string_lossy().into_owned();
        let os_home = get(&env, OS_HOME_ENV).map(PathBuf::from);
        // omp keeps usage (`stats.db`) and `.env` in its config root, which it reads relative to the home folder, and
        // a named profile outranks both folders.
        for (name, value) in [
            ("PI_CODING_AGENT_DIR", text(self.agent_dir(None))),
            (
                "PI_CONFIG_DIR",
                text(config_dir(&self.home.join(".omp"), os_home.as_deref())),
            ),
            ("OMP_PROFILE", "default".to_owned()),
            ("PI_PROFILE", "default".to_owned()),
        ] {
            if get(&env, name).is_none() {
                env.push((name.to_owned(), value));
            }
        }
        env.push((HOME_ENV.to_owned(), text(self.home.clone())));
        env
    }
}

/// `root` as `PI_CONFIG_DIR` spells it, from the home folder. A root on another drive has no such spelling: it gets a
/// reserved name in the home folder instead of the person's `.omp`.
fn config_dir(root: &Path, os_home: Option<&Path>) -> PathBuf {
    let reserved = || {
        let name: String = root
            .to_string_lossy()
            .chars()
            .map(|c| if c.is_alphanumeric() { c } else { '-' })
            .collect();
        Path::new(".momo").join("profiles").join(name)
    };
    let Some(home) = os_home.filter(|home| home.is_absolute()) else {
        return reserved();
    };
    let (from, to): (Vec<Component>, Vec<Component>) =
        (home.components().collect(), root.components().collect());
    let same = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    if same == 0 {
        return reserved();
    }
    std::iter::repeat_n(Component::ParentDir, from.len() - same)
        .chain(to[same..].iter().copied())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn env(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    fn root() -> PathBuf {
        PathBuf::from(if cfg!(windows) { r"C:\" } else { "/" })
    }

    #[test]
    fn only_a_profile_other_than_the_persons_own_is_private() {
        let temp = tempfile::tempdir().unwrap();
        let own = temp.path().join("Application Support").join("momo");
        std::fs::create_dir_all(&own).unwrap();
        let spelled = temp
            .path()
            .join("Application Support")
            .join(".")
            .join("momo");
        assert_eq!(PrivateProfile::of(&own, &own, None), None);
        assert_eq!(
            PrivateProfile::of(&spelled, &own, Some("/t/home".into())),
            None
        );
        #[cfg(unix)]
        {
            let link = temp.path().join("link");
            std::os::unix::fs::symlink(&own, &link).unwrap();
            assert_eq!(PrivateProfile::of(&link, &own, None), None);
        }
        // Neither exists yet: a first launch without a switch is still the person's own profile.
        let fresh = temp.path().join("fresh");
        assert_eq!(PrivateProfile::of(&fresh, &fresh, None), None);

        let other = temp.path().join("other");
        let private = PrivateProfile::of(&other, &own, Some("".into())).unwrap();
        assert!(!private.launcher_isolates());
        assert_eq!(private.home, other);
        let named = PrivateProfile::of(&other, &own, Some(fresh.clone().into())).unwrap();
        assert!(named.launcher_isolates());
        assert_eq!(named.home, fresh);
    }

    #[test]
    fn a_private_profile_starts_without_the_persons_sign_ins_and_with_its_own_omp_folders() {
        let home = root().join("Users").join("a");
        let profile = root().join("tmp").join("profile");
        let private =
            PrivateProfile::of(&profile, &home.join("Library").join("momo"), None).unwrap();
        let got: BTreeMap<_, _> = private
            .environment(env(&[
                (OS_HOME_ENV, home.to_str().unwrap()),
                ("PATH", "/usr/bin"),
                ("GH_CONFIG_DIR", "/Users/a/.config/gh"),
                ("CLAUDE_CONFIG_DIR", "/real/accounts/claude_code/a"),
                ("CODEX_HOME", "/real/accounts/codex/a"),
                ("OMP_AGENT_DIR", "/real/accounts/omp/a"),
                ("PI_CODING_AGENT_DIR", "/real/accounts/omp/a"),
                ("PI_CONFIG_DIR", "Library/momo/accounts/omp/a"),
                ("OMP_PROFILE", "work"),
                ("ANTHROPIC_API_KEY", "key"),
                ("openai_api_key", "key"),
                (HOME_ENV, "/stale"),
            ]))
            .into_iter()
            .collect();
        let text = |path: PathBuf| path.to_string_lossy().into_owned();
        let up = Path::new("..").join("..");
        assert_eq!(
            got,
            env(&[
                (OS_HOME_ENV, home.to_str().unwrap()),
                ("PATH", "/usr/bin"),
                ("GH_CONFIG_DIR", "/Users/a/.config/gh"),
                (
                    "PI_CODING_AGENT_DIR",
                    &text(profile.join(".omp").join("agent"))
                ),
                (
                    "PI_CONFIG_DIR",
                    &text(up.join("tmp").join("profile").join(".omp"))
                ),
                ("OMP_PROFILE", "default"),
                ("PI_PROFILE", "default"),
                (HOME_ENV, &text(profile)),
            ])
            .into_iter()
            .collect()
        );
    }

    #[test]
    fn a_launcher_that_names_the_home_keeps_the_folders_it_set() {
        let home = root().join("t").join("home");
        let private = PrivateProfile::of(
            &root().join("t").join("desktop"),
            &root().join("own"),
            Some(home.clone().into()),
        )
        .unwrap();
        let get = |env: &[(String, String)], name: &str| {
            env.iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
        };
        let kept = private.environment(env(&[
            (OS_HOME_ENV, home.to_str().unwrap()),
            ("PI_CODING_AGENT_DIR", "/t/agent"),
            ("PI_CONFIG_DIR", "t"),
            ("PI_PROFILE", ""),
            ("ANTHROPIC_API_KEY", "test"),
            ("CLAUDE_CONFIG_DIR", "/real/accounts/claude_code/a"),
        ]));
        assert_eq!(get(&kept, "PI_CODING_AGENT_DIR").unwrap(), "/t/agent");
        assert_eq!(get(&kept, "PI_CONFIG_DIR").unwrap(), "t");
        assert_eq!(get(&kept, "PI_PROFILE").unwrap(), "");
        assert_eq!(get(&kept, "ANTHROPIC_API_KEY").unwrap(), "test");
        assert_eq!(get(&kept, "CLAUDE_CONFIG_DIR"), None);
        assert_eq!(
            private.agent_dir(Some("/t/agent".into())),
            Path::new("/t/agent")
        );

        // What it left out, or empty, is the named home's, never the person's.
        let filled = private.environment(env(&[
            (OS_HOME_ENV, home.to_str().unwrap()),
            ("PI_CODING_AGENT_DIR", ""),
        ]));
        let agent = home.join(".omp").join("agent");
        assert_eq!(
            get(&filled, "PI_CODING_AGENT_DIR").unwrap(),
            agent.to_string_lossy()
        );
        assert_eq!(get(&filled, "PI_CONFIG_DIR").unwrap(), ".omp");
        assert_eq!(private.agent_dir(Some("".into())), agent);
    }

    #[test]
    fn a_config_root_the_home_cannot_reach_never_falls_back_to_the_persons() {
        let profile = root().join("p").join(".omp");
        for home in [None, Some(Path::new("relative")), Some(Path::new(""))] {
            let dir = config_dir(&profile, home);
            assert!(dir.starts_with(".momo/profiles"), "{dir:?}");
            assert_ne!(dir, Path::new(".momo/profiles"));
        }
        #[cfg(windows)]
        assert!(
            config_dir(Path::new(r"D:\p\.omp"), Some(Path::new(r"C:\Users\a")))
                .starts_with(r".momo\profiles")
        );
    }
}
