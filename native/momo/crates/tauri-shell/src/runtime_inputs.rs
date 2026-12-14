//! The browser Preview runs. Momo ships none of its own (the owner's decision, 14 Dec 2026: the bundled Brave was
//! 71 % of the app): `MOMO_PREVIEW_BROWSER` when it names an executable file (a development build, CI or a custom
//! place), else the first Chromium browser installed in its standard place, in `momo_shellenv::browsers::PREVIEW`'s
//! order (Chrome, Edge, Chromium; Windows always has Edge). A Brave the person installed is never picked by itself
//! (the owner's decision, 14 Dec 2026): only `MOMO_PREVIEW_BROWSER` runs it. `shell_preview` launches the browser
//! with a profile of Momo's own, never the person's.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use momo_shellenv::browsers::{self, Platform};

/// The answer when this computer has none of them. The renderer knows the notice by this text
/// (`PREVIEW_BROWSER_MISSING`, `src/shared/preview.ts`).
pub const BROWSER_MISSING: &str =
    "Preview needs Google Chrome, Microsoft Edge or Chromium installed on this computer";

pub fn preview_binary() -> Result<PathBuf, String> {
    resolve(
        std::env::var_os("MOMO_PREVIEW_BROWSER").as_deref(),
        Platform::current(),
        &browsers::install_roots(),
    )
}

fn resolve(
    chosen: Option<&OsStr>,
    platform: Option<Platform>,
    roots: &[PathBuf],
) -> Result<PathBuf, String> {
    if let Some(chosen) = chosen.and_then(|chosen| executable_file(Path::new(chosen))) {
        return Ok(chosen);
    }
    let platform = platform.ok_or(BROWSER_MISSING)?;
    browsers::PREVIEW
        .iter()
        .filter_map(|install| install.executable(platform))
        .find_map(|relative| browsers::first_file(roots, &relative))
        .and_then(|found| executable_file(&found))
        .ok_or_else(|| BROWSER_MISSING.to_owned())
}

/// `path` as the regular file it resolves to, when it is absolute (a relative one would depend on the shell's folder).
fn executable_file(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    path.canonicalize().ok().filter(|path| path.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let mut nonce = [0_u8; 16];
            getrandom::fill(&mut nonce).unwrap();
            let root = std::env::temp_dir()
                .join(format!("preview-browser-{:x}", u128::from_le_bytes(nonce)));
            std::fs::create_dir(&root).unwrap();
            Self(root.canonicalize().unwrap())
        }
        /// An install root holding `install`'s executable for `platform`.
        fn install(&self, root: &str, install: browsers::Install, platform: Platform) -> PathBuf {
            let file = self
                .0
                .join(root)
                .join(install.executable(platform).unwrap());
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, b"browser").unwrap();
            file
        }
        fn root(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn chrome_comes_before_edge_and_chromium() {
        for platform in [Platform::Mac, Platform::Windows] {
            let fixture = Fixture::new();
            let roots = [fixture.root("system"), fixture.root("user")];
            let chromium = fixture.install("user", browsers::CHROMIUM, platform);
            assert_eq!(resolve(None, Some(platform), &roots).unwrap(), chromium);
            let edge = fixture.install("user", browsers::EDGE, platform);
            assert_eq!(resolve(None, Some(platform), &roots).unwrap(), edge);
            let chrome = fixture.install("user", browsers::CHROME, platform);
            assert_eq!(resolve(None, Some(platform), &roots).unwrap(), chrome);
        }
    }

    #[test]
    fn an_installed_brave_runs_only_when_the_variable_names_it() {
        for platform in [Platform::Mac, Platform::Windows] {
            let fixture = Fixture::new();
            let roots = [fixture.root("system")];
            let brave = fixture.install("system", browsers::BRAVE, platform);
            assert_eq!(
                resolve(None, Some(platform), &roots).unwrap_err(),
                BROWSER_MISSING
            );
            assert_eq!(
                resolve(Some(brave.as_os_str()), Some(platform), &roots).unwrap(),
                brave
            );
            let edge = fixture.install("system", browsers::EDGE, platform);
            assert_eq!(resolve(None, Some(platform), &roots).unwrap(), edge);
        }
    }

    #[test]
    fn the_variable_wins_when_it_names_an_executable_file() {
        let fixture = Fixture::new();
        let roots = [fixture.root("system")];
        let chrome = fixture.install("system", browsers::CHROME, Platform::Mac);
        let custom = fixture.install("custom", browsers::CHROMIUM, Platform::Mac);
        assert_eq!(
            resolve(Some(custom.as_os_str()), Some(Platform::Mac), &roots).unwrap(),
            custom
        );
        // A relative path, a folder or a missing file names no browser: the installed one runs.
        for chosen in [
            OsStr::new("Chromium"),
            fixture.root("custom").as_os_str(),
            fixture.root("missing").as_os_str(),
        ] {
            assert_eq!(
                resolve(Some(chosen), Some(Platform::Mac), &roots).unwrap(),
                chrome
            );
        }
    }

    #[test]
    fn no_installed_browser_answers_the_notice_the_renderer_knows() {
        let fixture = Fixture::new();
        let roots = [fixture.root("system")];
        // A folder where the executable belongs is no browser.
        std::fs::create_dir_all(
            fixture
                .root("system")
                .join(browsers::CHROME.executable(Platform::Windows).unwrap()),
        )
        .unwrap();
        assert_eq!(
            resolve(None, Some(Platform::Windows), &roots).unwrap_err(),
            BROWSER_MISSING
        );
        assert_eq!(resolve(None, None, &roots).unwrap_err(), BROWSER_MISSING);
        let shared = include_str!("../../../../../src/shared/preview.ts");
        let spelled = shared
            .split("export const PREVIEW_BROWSER_MISSING =")
            .nth(1)
            .and_then(|rest| rest.split('"').nth(1));
        assert_eq!(
            spelled,
            Some(BROWSER_MISSING),
            "src/shared/preview.ts spells the notice as this shell does"
        );
    }
}
