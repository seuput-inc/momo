//! Where each provider CLI's vendor publishes its standalone build, read the way the vendor's own installer reads it.
//! Only the vendors' HTTPS endpoints are used, never a mirror or a package name of our own:
//!
//! - Claude Code (`claude`): `https://claude.ai/install.sh` / `install.ps1` (served from
//!   `downloads.claude.ai/claude-code-releases/bootstrap.*`) read `<base>/latest`, then `<base>/<v>/manifest.json`
//!   (`platforms.<platform>.{binary, checksum, size}`, SHA-256) and download `<base>/<v>/<platform>/<binary>`.
//! - Codex CLI (`codex`): `https://chatgpt.com/codex/install.sh` / `install.ps1` (served from
//!   `releases.openai.com/codex/install.*`) read `<base>/channels/latest` (a GitHub-release document: `tag_name`
//!   `rust-v<v>`, `assets[].{name, digest: "sha256:<hex>"}`) and download `<base>/releases/<v>/codex-package-<target>.tar.gz`,
//!   whose `bin/codex[.exe]` is the CLI.
//! - Antigravity CLI (`agy`): `https://antigravity.google/cli/install.sh` / `install.ps1` read
//!   `<updater>/manifests/<platform>.json` (`{version, url, sha512}`); the macOS/Linux payload is a `.tar.gz` holding
//!   `antigravity`, the Windows one the bare `.exe`.
//!
//! The vendors' scripts end by running the CLI's own `install` (shell profile and PATH edits); Momo never does: the
//! managed copy lives in Momo's data folder and is found by Momo's discovery, so the person's shell stays untouched.

use serde_json::Value;

use crate::agent::types::ProviderCliKind;

pub const CLAUDE_BASE: &str = "https://downloads.claude.ai/claude-code-releases";
pub const CODEX_BASE: &str = "https://releases.openai.com/codex";
pub const AGY_BASE: &str = "https://antigravity-cli-auto-updater-974169037036.us-central1.run.app";

/// The official download pages named when a platform has no unattended build.
pub fn download_page(kind: ProviderCliKind) -> &'static str {
    match kind {
        ProviderCliKind::ClaudeCode => "https://code.claude.com/docs/en/setup",
        ProviderCliKind::Codex => {
            "https://github.com/openai/codex#installing-and-running-codex-cli"
        }
        ProviderCliKind::Antigravity => "https://antigravity.google/cli",
        ProviderCliKind::GenericPty => "",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    Mac,
    Windows,
    Linux,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arch {
    Arm64,
    X64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Platform {
    pub os: Os,
    pub arch: Arch,
}

impl Platform {
    pub fn host() -> Option<Self> {
        let os = if cfg!(target_os = "macos") {
            Os::Mac
        } else if cfg!(windows) {
            Os::Windows
        } else if cfg!(target_os = "linux") {
            Os::Linux
        } else {
            return None;
        };
        let arch = if cfg!(target_arch = "aarch64") {
            Arch::Arm64
        } else if cfg!(target_arch = "x86_64") {
            Arch::X64
        } else {
            return None;
        };
        Some(Self { os, arch })
    }

    pub fn is_windows(self) -> bool {
        self.os == Os::Windows
    }

    fn exe(self, stem: &str) -> String {
        if self.is_windows() {
            format!("{stem}.exe")
        } else {
            stem.to_owned()
        }
    }
}

/// The published digest a download must match before it is used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Digest {
    Sha256(String),
    Sha512(String),
}

/// How the downloaded file becomes the version folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Payload {
    /// The file is the executable itself.
    Binary,
    /// A gzip tar; `entry` names the one member that is the executable (renamed to the CLI's name), `None` keeps the
    /// whole package as published.
    TarGz { entry: Option<String> },
}

/// One release of one CLI for one platform.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    pub url: String,
    pub digest: Digest,
    pub payload: Payload,
    /// Bytes, when the vendor publishes them.
    pub size: Option<u64>,
}

/// The executable's path inside a managed version folder.
pub fn exe_rel_path(kind: ProviderCliKind, platform: Platform) -> Option<String> {
    let sep = if platform.is_windows() { "\\" } else { "/" };
    match kind {
        ProviderCliKind::ClaudeCode => Some(platform.exe("claude")),
        ProviderCliKind::Codex => Some(format!("bin{sep}{}", platform.exe("codex"))),
        ProviderCliKind::Antigravity => Some(platform.exe("agy")),
        ProviderCliKind::GenericPty => None,
    }
}

/// The first URL a lookup of the newest version reads.
pub fn latest_url(kind: ProviderCliKind, platform: Platform) -> Option<String> {
    match kind {
        ProviderCliKind::ClaudeCode => {
            claude_platform(platform)?;
            Some(format!("{CLAUDE_BASE}/latest"))
        }
        ProviderCliKind::Codex => {
            codex_target(platform)?;
            Some(format!("{CODEX_BASE}/channels/latest"))
        }
        ProviderCliKind::Antigravity => Some(format!(
            "{AGY_BASE}/manifests/{}.json",
            agy_platform(platform)?
        )),
        ProviderCliKind::GenericPty => None,
    }
}

pub fn claude_platform(platform: Platform) -> Option<&'static str> {
    Some(match (platform.os, platform.arch) {
        (Os::Mac, Arch::Arm64) => "darwin-arm64",
        (Os::Mac, Arch::X64) => "darwin-x64",
        (Os::Windows, Arch::X64) => "win32-x64",
        (Os::Windows, Arch::Arm64) => "win32-arm64",
        (Os::Linux, Arch::X64) => "linux-x64",
        (Os::Linux, Arch::Arm64) => "linux-arm64",
    })
}

pub fn codex_target(platform: Platform) -> Option<&'static str> {
    Some(match (platform.os, platform.arch) {
        (Os::Mac, Arch::Arm64) => "aarch64-apple-darwin",
        (Os::Mac, Arch::X64) => "x86_64-apple-darwin",
        (Os::Windows, Arch::X64) => "x86_64-pc-windows-msvc",
        (Os::Windows, Arch::Arm64) => "aarch64-pc-windows-msvc",
        (Os::Linux, Arch::X64) => "x86_64-unknown-linux-musl",
        (Os::Linux, Arch::Arm64) => "aarch64-unknown-linux-musl",
    })
}

pub fn agy_platform(platform: Platform) -> Option<&'static str> {
    Some(match (platform.os, platform.arch) {
        (Os::Mac, Arch::Arm64) => "darwin_arm64",
        (Os::Mac, Arch::X64) => "darwin_amd64",
        (Os::Windows, Arch::X64) => "windows_amd64",
        (Os::Windows, Arch::Arm64) => "windows_arm64",
        (Os::Linux, Arch::X64) => "linux_amd64",
        (Os::Linux, Arch::Arm64) => "linux_arm64",
    })
}

/// `x.y.z` with an optional `-pre` tail, nothing else: what a URL path may carry.
pub fn is_plain_version(text: &str) -> bool {
    let (core, pre) = text.split_once('-').unwrap_or((text, ""));
    let parts: Vec<&str> = core.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        && pre
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
}

fn hex_of(text: &str, len: usize) -> Option<String> {
    let text = text.trim().to_ascii_lowercase();
    (text.len() == len && text.bytes().all(|b| b.is_ascii_hexdigit())).then_some(text)
}

/// Claude Code's `latest` answer: one version line.
pub fn claude_version(latest: &str) -> Result<String, String> {
    let version = latest.trim();
    if is_plain_version(version) {
        Ok(version.to_owned())
    } else {
        Err("downloads.claude.ai did not answer a version (unreachable or not offered in this region)".into())
    }
}

/// Claude Code's `<v>/manifest.json` → the release for `platform`.
pub fn claude_release(
    version: &str,
    manifest: &str,
    platform: Platform,
) -> Result<Release, String> {
    let key = claude_platform(platform).ok_or("Claude Code has no build for this platform")?;
    let doc: Value = serde_json::from_str(manifest).map_err(|e| format!("manifest.json: {e}"))?;
    let entry = &doc["platforms"][key];
    let checksum = entry["checksum"]
        .as_str()
        .and_then(|c| hex_of(c, 64))
        .ok_or_else(|| format!("manifest.json has no checksum for {key}"))?;
    let binary = entry["binary"]
        .as_str()
        .unwrap_or(if platform.is_windows() {
            "claude.exe"
        } else {
            "claude"
        });
    if binary.contains(['/', '\\']) || binary.contains("..") {
        return Err("manifest.json names an unexpected binary".into());
    }
    Ok(Release {
        version: version.to_owned(),
        url: format!("{CLAUDE_BASE}/{version}/{key}/{binary}"),
        digest: Digest::Sha256(checksum),
        payload: Payload::Binary,
        size: entry["size"].as_u64(),
    })
}

/// Codex's `channels/latest` document → the release for `platform`.
pub fn codex_release(channel: &str, platform: Platform) -> Result<Release, String> {
    let target = codex_target(platform).ok_or("Codex has no build for this platform")?;
    let doc: Value = serde_json::from_str(channel).map_err(|e| format!("codex channel: {e}"))?;
    let tag = doc["tag_name"].as_str().unwrap_or_default();
    let version = tag.strip_prefix("rust-v").unwrap_or(tag);
    if !is_plain_version(version) {
        return Err(format!("codex channel names no version (`{tag}`)"));
    }
    let asset = format!("codex-package-{target}.tar.gz");
    let digest = doc["assets"]
        .as_array()
        .and_then(|assets| assets.iter().find(|a| a["name"] == asset.as_str()))
        .and_then(|a| a["digest"].as_str())
        .and_then(|d| d.strip_prefix("sha256:"))
        .and_then(|d| hex_of(d, 64))
        .ok_or_else(|| format!("codex {version} lists no SHA-256 for {asset}"))?;
    Ok(Release {
        version: version.to_owned(),
        url: format!("{CODEX_BASE}/releases/{version}/{asset}"),
        digest: Digest::Sha256(digest),
        payload: Payload::TarGz { entry: None },
        size: None,
    })
}

/// Antigravity's platform manifest → its release.
pub fn agy_release(manifest: &str, platform: Platform) -> Result<Release, String> {
    let doc: Value =
        serde_json::from_str(manifest).map_err(|e| format!("antigravity manifest: {e}"))?;
    let version = doc["version"].as_str().unwrap_or_default().trim();
    if !is_plain_version(version) {
        return Err("antigravity manifest names no version".into());
    }
    let url = doc["url"].as_str().unwrap_or_default();
    if !url.starts_with("https://") {
        return Err("antigravity manifest names no HTTPS download".into());
    }
    let digest = doc["sha512"]
        .as_str()
        .and_then(|d| hex_of(d, 128))
        .ok_or("antigravity manifest has no SHA-512")?;
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let payload = if path.ends_with(".tar.gz") || path.ends_with(".tgz") {
        Payload::TarGz {
            entry: Some("antigravity".into()),
        }
    } else if !platform.is_windows() || path.ends_with(".exe") {
        Payload::Binary
    } else {
        return Err("antigravity manifest names an unexpected payload".into());
    };
    Ok(Release {
        version: version.to_owned(),
        url: url.to_owned(),
        digest: Digest::Sha512(digest),
        payload,
        size: None,
    })
}

/// A CLI's own updater for a copy the person installed (run only on a copy that is theirs and writable, with no
/// session of it running): Claude Code's native installer keeps versions beside its launcher, Antigravity replaces its
/// binary. Codex has none (its owner is npm, Homebrew or its own script): an outdated copy gets a managed one instead.
pub fn self_update_args(kind: ProviderCliKind) -> Option<&'static [&'static str]> {
    match kind {
        ProviderCliKind::ClaudeCode => Some(&["update"]),
        ProviderCliKind::Antigravity => Some(&["update"]),
        ProviderCliKind::Codex | ProviderCliKind::GenericPty => None,
    }
}
