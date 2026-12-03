//! What the CLI manager does outside the process (network, archives, child processes): one trait, so tests answer
//! it themselves with no network, and the machine's implementation.
//!
//! Every child process here is created with `CREATE_NO_WINDOW` on Windows (a background check never flashes a
//! console), runs with the app's own environment (`HOME`/`USERPROFILE` are never overridden: Claude Code reads its
//! macOS Keychain item and Windows its Credential Manager entry through the real home), has no stdin, and is bounded.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use http_body_util::BodyExt;
use hyper::header::CONTENT_LENGTH;
use sha2::{Digest as _, Sha256, Sha512};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use super::recipes::Digest;
use crate::agent::adapter::BoxFuture;
use crate::http::{self, Request};

/// Progress of one download: bytes so far, total when announced.
pub type ProgressFn<'a> = &'a (dyn Fn(u64, Option<u64>) + Send + Sync);

const USER_AGENT: &str = "momo-cli-tools";
const PAGE_TIMEOUT: Duration = Duration::from_secs(30);
const VERSION_TIMEOUT: Duration = Duration::from_secs(20);
const EXTRACT_TIMEOUT: Duration = Duration::from_secs(300);
const SELF_UPDATE_TIMEOUT: Duration = Duration::from_secs(600);
/// A download that makes no progress for this long has stalled.
const STALL_TIMEOUT: Duration = Duration::from_secs(120);

pub trait CliIo: Send + Sync {
    /// A small text document (a version, a manifest).
    fn fetch_text<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<String, String>>;
    /// Streams `url` to `dest`, verifying `digest`; `dest` does not exist after an error.
    fn download<'a>(
        &'a self,
        url: &'a str,
        dest: &'a Path,
        digest: &'a Digest,
        progress: ProgressFn<'a>,
    ) -> BoxFuture<'a, Result<(), String>>;
    /// Extracts a gzip tar into the existing folder `dest`.
    fn extract_tar_gz<'a>(
        &'a self,
        archive: &'a Path,
        dest: &'a Path,
    ) -> BoxFuture<'a, Result<(), String>>;
    /// `<exe> --version`'s output, `None` when it does not run.
    fn probe_version<'a>(&'a self, exe: &'a Path) -> BoxFuture<'a, Option<String>>;
    /// A CLI's own updater on a copy the person installed.
    fn run_self_update<'a>(
        &'a self,
        exe: &'a Path,
        args: &'a [&'static str],
    ) -> BoxFuture<'a, Result<(), String>>;
}

/// The machine.
pub struct SystemIo {
    /// The pref file whose `proxyUrl` every request honours (`proxy::pick`, the order every update uses).
    pub prefs_file: Option<PathBuf>,
}

impl SystemIo {
    async fn proxy(&self) -> Option<String> {
        let pref = self
            .prefs_file
            .as_ref()
            .and_then(|file| crate::prefs::get(&file.to_string_lossy(), "proxyUrl").ok())
            .flatten()
            .unwrap_or(serde_json::Value::Null);
        let system = async {
            tokio::task::spawn_blocking(|| momo_sysproxy::resolve(crate::proxy::PROBE_URL))
                .await
                .ok()
        };
        crate::proxy::pick(&pref, |name| std::env::var(name).ok(), system)
            .await
            .url
    }
}

pub(crate) fn no_window(command: &mut Command) {
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    #[cfg(not(windows))]
    let _ = command;
}

/// A command for a CLI binary or a system tool: no stdin, piped output, killed with its future.
fn quiet(program: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // Never let the CLI's own background updater race Momo's version check.
    command.env("DISABLE_AUTOUPDATER", "1");
    command.env("AGY_CLI_DISABLE_AUTO_UPDATE", "true");
    no_window(&mut command);
    command
}

async fn output_of(mut command: Command, bound: Duration) -> Result<(bool, String), String> {
    let run = tokio::time::timeout(bound, command.output())
        .await
        .map_err(|_| "timed out".to_owned())?
        .map_err(|e| e.to_string())?;
    let mut text = String::from_utf8_lossy(&run.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&run.stderr));
    Ok((run.status.success(), text))
}

fn last_lines(text: &str) -> String {
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(3)..].join(" / ")
}

enum Hasher {
    Sha256(Sha256),
    Sha512(Sha512),
}

impl Hasher {
    fn of(digest: &Digest) -> (Self, &str) {
        match digest {
            Digest::Sha256(hex) => (Self::Sha256(Sha256::new()), hex),
            Digest::Sha512(hex) => (Self::Sha512(Sha512::new()), hex),
        }
    }
    fn update(&mut self, bytes: &[u8]) {
        match self {
            Self::Sha256(h) => h.update(bytes),
            Self::Sha512(h) => h.update(bytes),
        }
    }
    fn hex(self) -> String {
        match self {
            Self::Sha256(h) => crate::hex(&h.finalize()),
            Self::Sha512(h) => crate::hex(&h.finalize()),
        }
    }
}

async fn stream_to(
    url: &str,
    dest: &Path,
    digest: &Digest,
    proxy: Option<&str>,
    progress: ProgressFn<'_>,
) -> Result<(), String> {
    let headers = [("user-agent", USER_AGENT)];
    let response = tokio::time::timeout(
        PAGE_TIMEOUT,
        http::open(Request {
            url,
            headers: &headers,
            body: None,
            proxy,
        }),
    )
    .await
    .map_err(|_| format!("{url}: no answer"))?
    .map_err(|f| format!("{url}: {}", crate::setup::net::describe(&f)))?;
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(format!("{url} answered {status}"));
    }
    let total = response
        .headers()
        .get(CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok());
    let mut file = tokio::fs::File::create(dest)
        .await
        .map_err(|e| format!("{}: {e}", dest.display()))?;
    let (mut hasher, expected) = Hasher::of(digest);
    let mut body = response.into_body();
    let mut received = 0_u64;
    progress(0, total);
    loop {
        let frame = tokio::time::timeout(STALL_TIMEOUT, body.frame())
            .await
            .map_err(|_| format!("{url}: the download stalled"))?;
        let Some(frame) = frame else { break };
        let frame = frame.map_err(|e| format!("{url}: {e}"))?;
        if let Ok(data) = frame.into_data() {
            hasher.update(&data);
            file.write_all(&data)
                .await
                .map_err(|e| format!("{}: {e}", dest.display()))?;
            received += data.len() as u64;
            progress(received, total);
        }
    }
    file.flush().await.map_err(|e| e.to_string())?;
    drop(file);
    let actual = hasher.hex();
    if actual != expected {
        return Err(format!(
            "checksum mismatch for {url}: the download does not match the vendor's published digest"
        ));
    }
    Ok(())
}

fn tar_program() -> PathBuf {
    #[cfg(windows)]
    {
        // The tar.exe Windows ships (bsdtar), never one a PATH entry could put first.
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        PathBuf::from(root).join("System32").join("tar.exe")
    }
    #[cfg(not(windows))]
    {
        PathBuf::from("/usr/bin/tar")
    }
}

impl CliIo for SystemIo {
    fn fetch_text<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(async move {
            let proxy = self.proxy().await;
            let headers = [("user-agent", USER_AGENT)];
            let sent = tokio::time::timeout(
                PAGE_TIMEOUT,
                http::send(Request {
                    url,
                    headers: &headers,
                    body: None,
                    proxy: proxy.as_deref(),
                }),
            )
            .await
            .map_err(|_| format!("{url}: no answer"))?
            .map_err(|f| format!("{url}: {}", crate::setup::net::describe(&f)))?;
            if !(200..300).contains(&sent.status) {
                return Err(format!("{url} answered {}", sent.status));
            }
            Ok(String::from_utf8_lossy(&sent.body).into_owned())
        })
    }

    fn download<'a>(
        &'a self,
        url: &'a str,
        dest: &'a Path,
        digest: &'a Digest,
        progress: ProgressFn<'a>,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            if !url.starts_with("https://") {
                return Err(format!("refusing a non-HTTPS download: {url}"));
            }
            let proxy = self.proxy().await;
            let outcome = stream_to(url, dest, digest, proxy.as_deref(), progress).await;
            if outcome.is_err() {
                let _ = tokio::fs::remove_file(dest).await;
            }
            outcome
        })
    }

    fn extract_tar_gz<'a>(
        &'a self,
        archive: &'a Path,
        dest: &'a Path,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let archive = archive.to_string_lossy().into_owned();
            let dest_text = dest.to_string_lossy().into_owned();
            let command = quiet(&tar_program(), &["-xzf", &archive, "-C", &dest_text]);
            match output_of(command, EXTRACT_TIMEOUT).await? {
                (true, _) => Ok(()),
                (false, text) => Err(format!("tar could not extract: {}", last_lines(&text))),
            }
        })
    }

    fn probe_version<'a>(&'a self, exe: &'a Path) -> BoxFuture<'a, Option<String>> {
        Box::pin(async move {
            let command = probe_command(exe);
            let (ok, text) = output_of(command, VERSION_TIMEOUT).await.ok()?;
            ok.then(|| crate::tools::spawn::parse_omp_version(&text))
                .flatten()
        })
    }

    fn run_self_update<'a>(
        &'a self,
        exe: &'a Path,
        args: &'a [&'static str],
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let mut command = quiet(exe, args);
            command.env_remove("DISABLE_AUTOUPDATER");
            command.env_remove("AGY_CLI_DISABLE_AUTO_UPDATE");
            match output_of(command, SELF_UPDATE_TIMEOUT).await? {
                (true, _) => Ok(()),
                (false, text) => Err(last_lines(&text)),
            }
        })
    }
}

/// `<exe> --version`; a Windows `.cmd`/`.bat` shim (an npm global) runs through `cmd.exe` with the one quoting rule
/// every CLI spawn uses (`detect::quote_cmd_arg`).
fn probe_command(exe: &Path) -> Command {
    #[cfg(windows)]
    if crate::agent::backends::detect::is_windows_cmd_shim(exe) {
        use crate::agent::backends::detect::quote_cmd_arg;
        use std::os::windows::process::CommandExt as _;
        let comspec = std::env::var_os("ComSpec").unwrap_or_else(|| "cmd.exe".into());
        let mut command = quiet(Path::new(&comspec), &[]);
        let line = format!("{} --version", quote_cmd_arg(&exe.to_string_lossy()));
        command.as_std_mut().raw_arg(format!("/d /s /c \"{line}\""));
        return command;
    }
    quiet(exe, &["--version"])
}

#[cfg(test)]
pub(super) fn quiet_for_test(program: &Path) -> Command {
    quiet(program, &["--version"])
}

#[cfg(all(test, windows))]
pub(super) fn probe_command_for_test(exe: &Path) -> Command {
    probe_command(exe)
}
