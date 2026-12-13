//! The omp package a launcher runs, read from its `package.json` without starting it.

use std::path::Path;

use serde_json::Value;

use crate::json::whole_surrogates;

/// The `version` the `@oh-my-pi/pi-coding-agent` package behind `launcher` states, as written (`19.6.0-beta.1` keeps
/// its prerelease). A Bun or npm global install links `<package>/dist/cli.js`; any other layout (a compiled omp, a
/// Windows shim) is `None`, and only running it can tell.
pub async fn package_version(launcher: &Path) -> Option<String> {
    let target = tokio::fs::canonicalize(launcher).await.ok()?;
    let dir = target.parent().unwrap_or(&target);
    let file = dir.parent().unwrap_or(dir).join("package.json");
    let bytes = tokio::fs::read(file).await.ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let manifest: Value = serde_json::from_str(&whole_surrogates(&text)).ok()?;
    if manifest.get("name")?.as_str()? != "@oh-my-pi/pi-coding-agent" {
        return None;
    }
    Some(manifest.get("version")?.as_str()?.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reads_the_package_behind_the_launcher_with_its_prerelease() {
        let temp = tempfile::tempdir().unwrap();
        let package = temp.path().join("pi-coding-agent");
        std::fs::create_dir_all(package.join("dist")).unwrap();
        let script = package.join("dist").join("cli.js");
        std::fs::write(&script, "").unwrap();
        let manifest = |name: &str, version: &str| {
            let text = serde_json::json!({"name": name, "version": version}).to_string();
            std::fs::write(package.join("package.json"), text).unwrap();
        };
        manifest("@oh-my-pi/pi-coding-agent", "19.6.0-beta.1");
        assert_eq!(
            package_version(&script).await.as_deref(),
            Some("19.6.0-beta.1")
        );
        #[cfg(unix)]
        {
            let launcher = temp.path().join("omp");
            std::os::unix::fs::symlink(&script, &launcher).unwrap();
            assert_eq!(
                package_version(&launcher).await.as_deref(),
                Some("19.6.0-beta.1")
            );
        }
        manifest("@anthropic-ai/claude-code", "19.6.0");
        assert_eq!(package_version(&script).await, None);
        assert_eq!(package_version(&temp.path().join("missing")).await, None);
    }
}
