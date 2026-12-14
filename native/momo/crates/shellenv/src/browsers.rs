//! Where the Chromium browsers Momo knows are installed, one table for both readers: the Default browser setting's
//! detection in the core (`momo_services::browsers`) and the browser Preview runs (`tauri-shell`'s
//! `runtime_inputs::preview_binary`). Momo ships no browser of its own (the owner's decision, 14 Dec 2026).

use std::path::{Path, PathBuf};

/// The platforms Momo ships on, whose install places this table knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Mac,
    Windows,
}

impl Platform {
    /// This computer's, or none where Momo does not ship.
    pub const fn current() -> Option<Self> {
        if cfg!(target_os = "macos") {
            Some(Self::Mac)
        } else if cfg!(windows) {
            Some(Self::Windows)
        } else {
            None
        }
    }
}

/// One browser's standard install place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Install {
    /// macOS: the bundle under an applications folder and its executable under `Contents/MacOS`.
    pub mac: Option<(&'static str, &'static str)>,
    /// Windows: the executable under a program folder.
    pub windows: Option<&'static [&'static str]>,
}

pub const CHROME: Install = Install {
    mac: Some(("Google Chrome.app", "Google Chrome")),
    windows: Some(&["Google", "Chrome", "Application", "chrome.exe"]),
};
pub const EDGE: Install = Install {
    mac: Some(("Microsoft Edge.app", "Microsoft Edge")),
    windows: Some(&["Microsoft", "Edge", "Application", "msedge.exe"]),
};
pub const BRAVE: Install = Install {
    mac: Some(("Brave Browser.app", "Brave Browser")),
    windows: Some(&["BraveSoftware", "Brave-Browser", "Application", "brave.exe"]),
};
/// Arc ships as a Store app on Windows, with no standard install place to look in.
pub const ARC: Install = Install {
    mac: Some(("Arc.app", "Arc")),
    windows: None,
};
pub const CHROMIUM: Install = Install {
    mac: Some(("Chromium.app", "Chromium")),
    windows: Some(&["Chromium", "Application", "chrome.exe"]),
};

/// The browsers Preview finds by itself, in the order it tries them (the owner's order, 14 Dec 2026). Brave is not
/// among them (the owner's decision: Preview never picks it unasked; `MOMO_PREVIEW_BROWSER` can name it), and Arc
/// runs no headless browser.
pub const PREVIEW: [Install; 3] = [CHROME, EDGE, CHROMIUM];

impl Install {
    /// What an install root holds: the bundle (macOS) or the executable (Windows).
    pub fn installed(&self, platform: Platform) -> Option<PathBuf> {
        match platform {
            Platform::Mac => self.mac.map(|(app, _)| PathBuf::from(app)),
            Platform::Windows => self.windows.map(joined),
        }
    }

    /// The executable under an install root.
    pub fn executable(&self, platform: Platform) -> Option<PathBuf> {
        match platform {
            Platform::Mac => self
                .mac
                .map(|(app, binary)| joined(&[app, "Contents", "MacOS", binary])),
            Platform::Windows => self.windows.map(joined),
        }
    }
}

fn joined(parts: &[&str]) -> PathBuf {
    parts.iter().collect()
}

/// The folders this computer installs browsers in: `/Applications` and the person's `~/Applications` on macOS;
/// `%ProgramFiles%`, `%ProgramFiles(x86)%` and the person's `%LOCALAPPDATA%` (a per-user Chrome) on Windows.
pub fn install_roots() -> Vec<PathBuf> {
    let env = |name: &str| {
        std::env::var_os(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    match Platform::current() {
        Some(Platform::Mac) => std::iter::once(PathBuf::from("/Applications"))
            .chain(env("HOME").map(|home| home.join("Applications")))
            .collect(),
        Some(Platform::Windows) => ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
            .into_iter()
            .filter_map(env)
            .collect(),
        None => Vec::new(),
    }
}

/// The first of `roots` holding `relative` as a regular file (a link is followed).
pub fn first_file(roots: &[PathBuf], relative: &Path) -> Option<PathBuf> {
    roots
        .iter()
        .map(|root| root.join(relative))
        .find(|candidate| candidate.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mac_browser_runs_from_its_bundle_and_a_windows_one_from_its_program_folder() {
        assert_eq!(
            CHROME.executable(Platform::Mac),
            Some(PathBuf::from(
                "Google Chrome.app/Contents/MacOS/Google Chrome"
            ))
        );
        assert_eq!(
            CHROME.installed(Platform::Mac),
            Some(PathBuf::from("Google Chrome.app"))
        );
        assert_eq!(
            EDGE.executable(Platform::Windows),
            Some(
                ["Microsoft", "Edge", "Application", "msedge.exe"]
                    .iter()
                    .collect()
            )
        );
        assert_eq!(ARC.executable(Platform::Windows), None);
    }

    #[test]
    fn preview_tries_chrome_then_edge_then_chromium_and_never_brave() {
        assert_eq!(PREVIEW, [CHROME, EDGE, CHROMIUM]);
        assert!(!PREVIEW.contains(&BRAVE));
        assert!(!PREVIEW.contains(&ARC));
    }

    #[test]
    fn the_first_root_holding_the_file_wins_and_a_folder_is_no_file() {
        let first = tempfile_dir("first");
        let second = tempfile_dir("second");
        let relative = Path::new("Chromium.app/Contents/MacOS/Chromium");
        std::fs::create_dir_all(first.join(relative)).unwrap();
        assert_eq!(first_file(&[first.clone(), second.clone()], relative), None);
        std::fs::create_dir_all(second.join(relative).parent().unwrap()).unwrap();
        std::fs::write(second.join(relative), b"").unwrap();
        assert_eq!(
            first_file(&[first.clone(), second.clone()], relative),
            Some(second.join(relative))
        );
        std::fs::remove_dir_all(first).unwrap();
        std::fs::remove_dir_all(second).unwrap();
    }

    fn tempfile_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "momo-shellenv-browsers-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
}
