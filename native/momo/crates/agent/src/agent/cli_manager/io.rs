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
use hyper::body::{Body, Bytes};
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
pub(crate) const VERSION_TIMEOUT: Duration = Duration::from_secs(20);
const EXTRACT_TIMEOUT: Duration = Duration::from_secs(300);
const SELF_UPDATE_TIMEOUT: Duration = Duration::from_secs(600);
/// A download that makes no progress for this long has stalled.
const STALL_TIMEOUT: Duration = Duration::from_secs(120);
/// A whole download, however steady, ends by then (Claude Code's ~420 MB binary at 1 Mbit/s takes about 56 min).
const DOWNLOAD_DEADLINE: Duration = Duration::from_secs(60 * 60);
/// The most a package may unpack to, and the most entries it may hold.
pub const UNPACK_MAX_BYTES: u64 = 1 << 30;
pub const UNPACK_MAX_ENTRIES: usize = 20_000;

pub trait CliIo: Send + Sync {
    /// A small text document (a version, a manifest).
    fn fetch_text<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<String, String>>;
    /// Streams `url` to `dest`, verifying `digest`; more than `max_bytes` (announced or arriving) ends it at once, as
    /// does [`DOWNLOAD_DEADLINE`]. `dest` does not exist after an error.
    fn download<'a>(
        &'a self,
        url: &'a str,
        dest: &'a Path,
        digest: &'a Digest,
        max_bytes: u64,
        progress: ProgressFn<'a>,
    ) -> BoxFuture<'a, Result<(), String>>;
    /// Unpacks a gzip tar into the existing, empty folder `dest` ([`unpack_tar_gz`]).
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

pub fn no_window(command: &mut Command) {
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
    #[cfg(windows)]
    crate::agent::backends::detect::apply_agy_homes(&mut command, program, &Default::default());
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
    max_bytes: u64,
    proxy: Option<&str>,
    progress: ProgressFn<'_>,
) -> Result<(), String> {
    let headers = [("user-agent", USER_AGENT)];
    let response = tokio::time::timeout(
        PAGE_TIMEOUT,
        http::open_https(Request {
            url,
            headers: &headers,
            body: None,
            proxy,
        }),
    )
    .await
    .map_err(|_| format!("{url}: no answer"))?
    .map_err(|f| format!("{url}: {}", crate::http::describe(&f)))?;
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(format!("{url} answered {status}"));
    }
    let total = response
        .headers()
        .get(CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok());
    write_body(
        response.into_body(),
        total,
        dest,
        digest,
        max_bytes,
        progress,
    )
    .await
    .map_err(|e| format!("{url}: {e}"))
}

/// Writes `body` to a new file `dest`, hashing as it goes. An announced length or the bytes so far past `max_bytes`
/// end it before anything more is written; the digest must match the vendor's.
pub(super) async fn write_body<B>(
    body: B,
    announced: Option<u64>,
    dest: &Path,
    digest: &Digest,
    max_bytes: u64,
    progress: ProgressFn<'_>,
) -> Result<(), String>
where
    B: Body<Data = Bytes> + Unpin,
    B::Error: std::fmt::Display,
{
    if announced.is_some_and(|total| total > max_bytes) {
        return Err(format!(
            "the download is larger than expected ({} bytes, at most {max_bytes})",
            announced.unwrap_or_default()
        ));
    }
    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dest)
        .await
        .map_err(|e| format!("{}: {e}", dest.display()))?;
    let (mut hasher, expected) = Hasher::of(digest);
    let mut body = body;
    let mut received = 0_u64;
    progress(0, announced);
    loop {
        let frame = tokio::time::timeout(STALL_TIMEOUT, body.frame())
            .await
            .map_err(|_| "the download stalled".to_owned())?;
        let Some(frame) = frame else { break };
        let frame = frame.map_err(|e| e.to_string())?;
        if let Ok(data) = frame.into_data() {
            received += data.len() as u64;
            if received > max_bytes {
                return Err(format!(
                    "the download is larger than expected (past {max_bytes} bytes)"
                ));
            }
            hasher.update(&data);
            file.write_all(&data)
                .await
                .map_err(|e| format!("{}: {e}", dest.display()))?;
            progress(received, announced);
        }
    }
    file.flush().await.map_err(|e| e.to_string())?;
    drop(file);
    if hasher.hex() != expected {
        return Err(
            "checksum mismatch: the download does not match the vendor's published digest".into(),
        );
    }
    Ok(())
}

/// A path inside an archive as a relative path of plain names (`./` dropped): no root, drive, `..` or empty path.
fn archive_path(raw: &Path) -> Result<PathBuf, String> {
    let mut rel = PathBuf::new();
    for component in raw.components() {
        match component {
            std::path::Component::Normal(name) => {
                let text = name.to_string_lossy();
                // A Windows drive or stream (`C:`, `name:stream`) never names a file here.
                if text.contains(':') || text.contains('\\') {
                    return Err(format!("the archive names `{}`", raw.display()));
                }
                rel.push(name);
            }
            std::path::Component::CurDir => {}
            _ => return Err(format!("the archive names `{}`", raw.display())),
        }
    }
    if rel.as_os_str().is_empty() {
        return Err("the archive names an empty path".into());
    }
    Ok(rel)
}

/// Unpacks a gzip tar into `dest` (an existing, empty folder Momo made): only folders and regular files, each at a
/// plain relative path; a link of either kind, a device, an absolute or `..` path, more than `max_bytes` unpacked or
/// [`UNPACK_MAX_ENTRIES`] entries refuse the whole package. Nothing is ever written outside `dest`: every folder on
/// the way is made here (never a link), and a file is created new.
pub fn unpack_tar_gz(archive: &Path, dest: &Path, max_bytes: u64) -> Result<(), String> {
    let file = std::fs::File::open(archive).map_err(|e| format!("{}: {e}", archive.display()))?;
    let stream = Bounded::new(
        flate2::read::GzDecoder::new(std::io::BufReader::new(file)),
        max_bytes.saturating_add(UNPACK_HEADER_SLACK),
    );
    unpack_tar(stream, dest, max_bytes)
}

/// Room in the decompressed stream for the headers, padding and long-name records around `max_bytes` of files.
pub const UNPACK_HEADER_SLACK: u64 = 64 << 20;

/// A reader that fails (`InvalidData`) once more than its limit has been read: the decompressed tar stream as the
/// `tar` crate reads it, long-name and PAX records included, which it holds in memory whole.
pub struct Bounded<R> {
    inner: R,
    read: u64,
    limit: u64,
}

impl<R> Bounded<R> {
    pub fn new(inner: R, limit: u64) -> Self {
        Self {
            inner,
            read: 0,
            limit,
        }
    }
}

impl<R: std::io::Read> std::io::Read for Bounded<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.read = self.read.saturating_add(n as u64);
        if self.read > self.limit {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("archive exceeds max unpacked size ({} bytes)", self.limit),
            ));
        }
        Ok(n)
    }
}

/// [`unpack_tar_gz`]'s rules over a decompressed tar stream.
pub fn unpack_tar(stream: impl std::io::Read, dest: &Path, max_bytes: u64) -> Result<(), String> {
    use std::io::Read as _;
    let mut tar = tar::Archive::new(stream);
    let mut unpacked = 0_u64;
    let entries = tar
        .entries()
        .map_err(|e| format!("the archive cannot be read: {e}"))?;
    for (count, entry) in entries.enumerate() {
        if count >= UNPACK_MAX_ENTRIES {
            return Err(format!(
                "the archive holds more than {UNPACK_MAX_ENTRIES} entries"
            ));
        }
        let mut entry = entry.map_err(|e| format!("the archive cannot be read: {e}"))?;
        let kind = entry.header().entry_type();
        if kind.is_pax_global_extensions() {
            continue;
        }
        let raw = entry
            .path()
            .map_err(|e| format!("the archive names an unreadable path: {e}"))?
            .into_owned();
        // The archive's own root (`./`), which many tarballs list first: `dest` already is it.
        if kind.is_dir()
            && raw
                .components()
                .all(|c| matches!(c, std::path::Component::CurDir))
        {
            continue;
        }
        let rel = archive_path(&raw)?;
        let target = dest.join(&rel);
        if kind.is_dir() {
            std::fs::create_dir_all(&target).map_err(|e| format!("{}: {e}", target.display()))?;
            continue;
        }
        if !(kind.is_file() || kind == tar::EntryType::Continuous) {
            return Err(format!(
                "the archive holds `{}`, which is not a plain file or folder",
                raw.display()
            ));
        }
        let size = entry.size();
        unpacked = unpacked.saturating_add(size);
        if unpacked > max_bytes {
            return Err(format!(
                "the archive unpacks to more than {max_bytes} bytes"
            ));
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        let mut out = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
            .map_err(|e| format!("{}: {e}", target.display()))?;
        let copied = std::io::copy(&mut (&mut entry).take(size), &mut out)
            .map_err(|e| format!("{}: {e}", target.display()))?;
        if copied != size {
            return Err(format!("the archive ends inside `{}`", raw.display()));
        }
        #[cfg(unix)]
        if entry.header().mode().is_ok_and(|mode| mode & 0o111 != 0) {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755))
                .map_err(|e| format!("{}: {e}", target.display()))?;
        }
    }
    Ok(())
}

impl CliIo for SystemIo {
    fn fetch_text<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(async move {
            let proxy = self.proxy().await;
            let headers = [("user-agent", USER_AGENT)];
            let sent = tokio::time::timeout(
                PAGE_TIMEOUT,
                http::send_https(Request {
                    url,
                    headers: &headers,
                    body: None,
                    proxy: proxy.as_deref(),
                }),
            )
            .await
            .map_err(|_| format!("{url}: no answer"))?
            .map_err(|f| format!("{url}: {}", crate::http::describe(&f)))?;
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
        max_bytes: u64,
        progress: ProgressFn<'a>,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            if !url.starts_with("https://") {
                return Err(format!("refusing a non-HTTPS download: {url}"));
            }
            let proxy = self.proxy().await;
            let outcome = tokio::time::timeout(
                DOWNLOAD_DEADLINE,
                stream_to(url, dest, digest, max_bytes, proxy.as_deref(), progress),
            )
            .await
            .unwrap_or_else(|_| Err(format!("{url}: the download took too long")));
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
            let (archive, dest) = (archive.to_path_buf(), dest.to_path_buf());
            let work = tokio::task::spawn_blocking(move || {
                unpack_tar_gz(&archive, &dest, UNPACK_MAX_BYTES)
            });
            tokio::time::timeout(EXTRACT_TIMEOUT, work)
                .await
                .map_err(|_| "unpacking took too long".to_owned())?
                .map_err(|e| e.to_string())?
        })
    }

    fn probe_version<'a>(&'a self, exe: &'a Path) -> BoxFuture<'a, Option<String>> {
        Box::pin(async move {
            let command = probe_command(exe);
            let (ok, text) = output_of(command, VERSION_TIMEOUT).await.ok()?;
            ok.then(|| super::versions::parse_omp_version(&text))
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
