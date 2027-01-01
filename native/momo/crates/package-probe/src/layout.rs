//! Counterparts of resourcesOf and executableOf in scripts/verify-no-node.ts.
use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq, Eq)]
pub struct Layout {
    pub resources: PathBuf,
    pub executable: PathBuf,
}

impl Layout {
    /// Resolve a normalized package root without launching it. An unpacked
    /// macOS bundle can lose its suffix, so also check the resources entry.
    pub fn resolve(app: &Path) -> Self {
        let mac_resources = app.join("Contents").join("Resources");
        let bundle = app.file_name().is_some_and(|name| {
            name.to_string_lossy()
                .to_ascii_lowercase()
                .ends_with(".app")
        });
        if bundle || mac_resources.exists() {
            Self {
                resources: mac_resources,
                executable: app.join("Contents").join("MacOS").join("momo-shell"),
            }
        } else {
            Self {
                resources: app.join("resources"),
                executable: app.join("Momo.exe"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_case_suffix_selects_the_long_lived_shell() {
        let root = Path::new("Momo Trial.ApP");
        let layout = Layout::resolve(root);
        assert_eq!(layout.resources, root.join("Contents/Resources"));
        assert_eq!(layout.executable, root.join("Contents/MacOS/momo-shell"));
    }

    #[test]
    fn embedded_suffix_does_not_select_a_bundle() {
        let root = Path::new("Momo.app-unpacked");
        let layout = Layout::resolve(root);
        assert_eq!(layout.resources, root.join("resources"));
        assert_eq!(layout.executable, root.join("Momo.exe"));
    }
}
