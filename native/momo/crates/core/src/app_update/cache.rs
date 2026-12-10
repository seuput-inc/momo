//! Windows profiles share this NSIS cache with each other and older electron-updater releases.
use super::cache_lock::{self, Lock};
use crate::server::Fault;
use crate::update_feed::{WINDOWS_SETUP as SETUP, is_release_version};
use serde::Deserialize;
use serde_json::{Value, json};
use std::fs::{self, File, Metadata};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

// A download queues behind its own profile's startup pass before its bounded wait for other profiles.
static PASSES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const RETRY_SECS: [u64; 4] = [10, 60, 300, 900];

#[derive(Deserialize)]
pub(crate) struct Download {
    pub current: String,
    pub target: String,
}

#[derive(Default)]
pub(crate) struct Pass {
    files: usize,
    bytes: u64,
    kept: usize,
    reason: Option<String>,
    transient: bool,
}

impl Pass {
    fn remove(&mut self, file: &Path) -> bool {
        let result = fs::symlink_metadata(file).and_then(|meta| {
            if !meta.is_file() || reparse(&meta) {
                return Ok(false);
            }
            fs::remove_file(file)?;
            self.files += 1;
            self.bytes += meta.len();
            Ok(true)
        });
        match result {
            Ok(gone) => gone,
            Err(e) if e.kind() == io::ErrorKind::NotFound => true,
            Err(e) => {
                self.kept += 1;
                self.transient |= cache_lock::transient(&e);
                self.reason.get_or_insert_with(|| {
                    crate::fs::error::NodeError::new(&e, "remove", None).message
                });
                false
            }
        }
    }

    pub(crate) fn log(&self, retry: usize) -> Option<Value> {
        if self.files == 0 && self.kept == 0 {
            return None;
        }
        let mut log = json!({"event":"cache-pruned", "files":self.files, "bytes":self.bytes});
        if let Some(reason) = &self.reason {
            log["kept"] = self.kept.into();
            log["reason"] = reason.as_str().into();
        }
        if retry > 0 {
            log["retry"] = retry.into()
        }
        Some(log)
    }
}

#[cfg(windows)]
fn reparse(meta: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes() & 0x400 != 0
}
#[cfg(not(windows))]
fn reparse(meta: &Metadata) -> bool {
    meta.is_symlink()
}

fn io_fault(e: io::Error) -> Fault {
    Fault::new("update_write", e.to_string())
}
fn unsafe_cache() -> Fault {
    Fault::new("cache_unsafe", "unsafe")
}
fn locked() -> Fault {
    Fault::new("cache_locked", "locked")
}

/// None is reserved for ENOENT. A junction, link or unexpected entry refuses the operation.
fn entry(path: &Path, directory: bool) -> Result<Option<Metadata>, Fault> {
    match fs::symlink_metadata(path) {
        Ok(m) if !reparse(&m) && (if directory { m.is_dir() } else { m.is_file() }) => Ok(Some(m)),
        Ok(_) => Err(unsafe_cache()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io_fault(e)),
    }
}

fn temporary(name: &str, prefix: &str, suffix: &str) -> bool {
    name.strip_prefix(prefix)
        .and_then(|s| s.strip_suffix(suffix))
        .is_some_and(|s| s.len() == 36 && s.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'))
}

fn legacy(name: &str) -> bool {
    if name == "update-info.json" {
        return true;
    }
    let Some(v) = name
        .strip_prefix("temp-")
        .unwrap_or(name)
        .strip_prefix("momo-")
        .and_then(|s| s.strip_suffix("-setup.exe"))
    else {
        return false;
    };
    !v.contains('+') && is_release_version(v)
}

fn entries(dir: &Path) -> impl Iterator<Item = (String, PathBuf)> {
    // Only a complete listing can establish that the setup is gone before removing its marker.
    fs::read_dir(dir)
        .and_then(|entries| entries.collect::<io::Result<Vec<_>>>())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|e| Some((e.file_name().to_str()?.to_ascii_lowercase(), e.path())))
}

fn marker_text(marker: &Path) -> Option<String> {
    entry(marker, false).ok().flatten()?;
    fs::read_to_string(marker).ok()
}

fn prune(root: &Path, pending: &Path, current: &str) -> Pass {
    let mut pass = Pass::default();
    for (name, file) in entries(root) {
        if name == "installer.exe" || temporary(&name, "momo-updater.lock.", ".stale") {
            pass.remove(&file);
        }
    }
    let mut installers = Vec::new();
    let mut markers = Vec::new();
    for (name, file) in entries(pending) {
        match name.as_str() {
            SETUP | "momo-windows-setup.exe.partial" => installers.push(file),
            "momo-windows-setup.exe.version" => markers.push(file),
            s if legacy(s) || temporary(s, "momo-windows-setup.exe.version.", ".tmp") => {
                pass.remove(&file);
            }
            _ => {}
        }
    }
    if let [marker] = markers.as_slice()
        && let Some(version) = marker_text(marker)
        && crate::tailscale::compare_versions(&version, current).is_some_and(|order| !order.is_gt())
        && marker_text(marker).as_ref() == Some(&version)
    {
        let mut gone = true;
        for file in installers {
            gone &= pass.remove(&file);
        }
        if gone {
            pass.remove(marker);
        }
    }
    pass
}

fn pending(root: &Path, create: bool) -> Result<PathBuf, Fault> {
    let path = root.join("pending");
    if create
        && let Err(e) = fs::create_dir(&path)
        && e.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(io_fault(e));
    }
    if entry(&path, true)?.is_some() {
        let expected = fs::canonicalize(root).map_err(io_fault)?.join("pending");
        let actual = fs::canonicalize(&path).map_err(io_fault)?;
        if !actual
            .as_os_str()
            .eq_ignore_ascii_case(expected.as_os_str())
        {
            return Err(unsafe_cache());
        }
    }
    Ok(path)
}

fn prune_once(root: &Path, version: &str) -> Result<Pass, Fault> {
    if entry(root, true)?.is_none() {
        return Ok(Pass::default());
    }
    let _lock = Lock::take(root, Duration::ZERO)
        .map_err(io_fault)?
        .ok_or_else(locked)?;
    Ok(prune(root, &pending(root, false)?, version))
}

fn single_link(file: &Path) -> io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(fs::symlink_metadata(file)?.nlink() == 1)
    }
    #[cfg(windows)]
    {
        Ok(crate::sys::file_identity(&File::open(file)?)?.2 == 1)
    }
}

/// The returned lock belongs to the transfer future through its hash check and final rename.
fn prepare(file: &Path, download: &Download) -> Result<(Lock, Pass), Fault> {
    let root = file
        .parent()
        .and_then(Path::parent)
        .ok_or_else(unsafe_cache)?;
    if file != root.join("pending").join(SETUP) {
        return Err(unsafe_cache());
    }
    fs::create_dir_all(root).map_err(io_fault)?;
    entry(root, true)?.ok_or_else(unsafe_cache)?;
    let lock = Lock::take(root, Duration::from_secs(10))
        .map_err(io_fault)?
        .ok_or_else(locked)?;
    let pending = pending(root, true)?;
    let pass = prune(root, &pending, &download.current);
    let marker = file.with_added_extension("version");
    let partial = file.with_added_extension("partial");
    entry(file, false)?;
    entry(&marker, false)?;
    let resume = marker_text(&marker).as_ref() == Some(&download.target);
    if entry(&partial, false)?.is_some() && (!resume || !single_link(&partial).map_err(io_fault)?) {
        fs::remove_file(partial).map_err(io_fault)?;
    }
    if !resume {
        let temp =
            marker.with_added_extension(format!("{}.tmp", cache_lock::token().map_err(io_fault)?));
        let mut out = File::create_new(&temp).map_err(io_fault)?;
        let write = out.write_all(download.target.as_bytes());
        drop(out);
        if let Err(e) = write.and_then(|()| fs::rename(&temp, marker)) {
            let _ = fs::remove_file(temp);
            return Err(io_fault(e));
        }
    }
    Ok((lock, pass))
}

async fn run_pass<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Fault> + Send + 'static,
) -> Result<T, Fault> {
    let _turn = PASSES.lock().await;
    tokio::task::spawn_blocking(work)
        .await
        .map_err(Fault::internal)?
}

pub(crate) async fn prepare_download(
    file: PathBuf,
    download: Download,
) -> Result<(Lock, Pass), Fault> {
    run_pass(move || prepare(&file, &download)).await
}

pub(super) async fn startup(
    root: PathBuf,
    current: String,
    out: crate::hub::Out,
    mut stop: tokio::sync::watch::Receiver<bool>,
) {
    for retry in 0..=RETRY_SECS.len() {
        let (root, current) = (root.clone(), current.clone());
        let result = run_pass(move || prune_once(&root, &current)).await;
        let again = result.as_ref().is_ok_and(|pass| pass.transient);
        let log = match result {
            Ok(pass) => pass.log(retry),
            Err(e) if matches!(e.code.as_ref(), "cache_locked" | "cache_unsafe") => {
                Some(json!({"event":"cache-prune-skipped","reason":e.message}))
            }
            Err(e) => Some(json!({"event":"cache-prune-failed","reason":e.message})),
        };
        if let Some(log) = log {
            out.push(&json!({"k":"log","area":"download","details":log}));
        }
        if !again || !retry_after(retry, &mut stop).await {
            break;
        }
    }
}

async fn retry_after(retry: usize, stop: &mut tokio::sync::watch::Receiver<bool>) -> bool {
    let Some(&delay) = RETRY_SECS.get(retry) else {
        return false;
    };
    tokio::select! {
        biased;
        _ = stop.wait_for(|stopped| *stopped) => false,
        () = crate::clock::sleep(Duration::from_secs(delay)) => true,
    }
}

#[cfg(test)]
#[path = "cache_tests.rs"]
mod tests;
