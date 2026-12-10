//! The on-disk protocol is shared with older Momo profiles, including their reclaim guards.
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use serde_json::{Value, json};

pub(super) const NAME: &str = "momo-updater.lock";
const STALE: Duration = Duration::from_secs(60);

pub(super) fn token() -> io::Result<String> {
    let mut bytes = [0; 16];
    crate::sys::random(&mut bytes)?;
    let hex = momo_base::hex(&bytes);
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

pub(super) fn transient(error: &io::Error) -> bool {
    #[cfg(windows)]
    if error.raw_os_error() == Some(303) {
        return true;
    } // ERROR_DELETE_PENDING
    matches!(
        crate::fs::error::uv_code(error),
        "EPERM" | "EBUSY" | "EACCES"
    )
}

fn retry<T>(mut work: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    for _ in 0..4 {
        match work() {
            Err(e) if transient(&e) => thread::sleep(Duration::from_millis(15)),
            result => return result,
        }
    }
    work()
}

fn missing(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::NotFound
}

struct Claim {
    path: PathBuf,
    text: String,
}

impl Claim {
    fn create(path: &Path) -> io::Result<(Self, File)> {
        let text = json!({"pid": std::process::id(), "token": token()?}).to_string();
        let mut file = retry(|| File::create_new(path))?;
        if let Err(e) = file.write_all(text.as_bytes()) {
            drop(file);
            let _ = retry(|| fs::remove_file(path));
            return Err(e);
        }
        Ok((
            Self {
                path: path.into(),
                text,
            },
            file,
        ))
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        if retry(|| fs::read_to_string(&self.path)).is_ok_and(|s| s == self.text) {
            let _ = retry(|| fs::remove_file(&self.path));
        }
    }
}

struct Seen {
    modified: SystemTime,
    text: Vec<u8>,
}

impl Seen {
    fn read(path: &Path) -> io::Result<Self> {
        let meta = retry(|| fs::symlink_metadata(path))?;
        if !meta.is_file() {
            return Err(io::Error::other("not a regular lock file"));
        }
        Ok(Self {
            modified: meta.modified()?,
            text: match retry(|| fs::read(path)) {
                Err(e) if missing(&e) => return Err(e),
                bytes => bytes.unwrap_or_default(),
            },
        })
    }

    fn stale(&self) -> bool {
        let owner = serde_json::from_slice::<Value>(&self.text).ok();
        if let Some(pid) = owner
            .and_then(|v| v["pid"].as_f64())
            .filter(|pid| *pid > 0.0 && pid.fract() == 0.0)
        {
            if pid > f64::from(u32::MAX) {
                return true;
            }
            let pid = pid as u32;
            #[cfg(unix)]
            return !crate::sys::alive(pid);
            #[cfg(windows)]
            return matches!(crate::sys::process_started_ms(pid), Ok(None));
        }
        self.modified.elapsed().is_ok_and(|age| age > STALE)
    }
}

fn identity(file: &File) -> io::Result<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = file.metadata()?;
        Ok((meta.dev(), meta.ino()))
    }
    #[cfg(windows)]
    {
        let (volume, index, _) = crate::sys::file_identity(file)?;
        Ok((volume.into(), index))
    }
}

/// Serialize recovery on the abandoned guard's inode. A waiter that opened an older
/// generation must never unlink the live guard that has since taken its name.
fn drop_dead_guard(path: &Path) -> io::Result<bool> {
    if !Seen::read(path)?.stale() {
        return Ok(false);
    }
    let mut file = retry(|| File::open(path))?;
    if file.try_lock().is_err() {
        return Ok(false);
    }
    let mut text = Vec::new();
    file.read_to_end(&mut text)?;
    let seen = Seen {
        modified: file.metadata()?.modified()?,
        text,
    };
    if !seen.stale() || identity(&file)? != identity(&retry(|| File::open(path))?)? {
        return Ok(false);
    }
    retry(|| fs::remove_file(path))?;
    Ok(true)
}

fn clear_stale(root: &Path, path: &Path) -> bool {
    match Seen::read(path) {
        Err(e) => return missing(&e),
        Ok(s) if !s.stale() => return false,
        _ => {}
    }
    let guard = root.join("momo-updater.lock.reclaim");
    match Claim::create(&guard) {
        Ok((_guard, _file)) => match Seen::read(path) {
            Ok(s) if s.stale() => retry(|| fs::remove_file(path)).is_ok(),
            Err(e) => missing(&e),
            _ => false,
        },
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            drop_dead_guard(&guard).unwrap_or(false)
        }
        Err(_) => false,
    }
}

pub(crate) struct Lock {
    // Dropping the sender wakes the heartbeat and closes its handle before removing the claim.
    stop: Option<mpsc::Sender<()>>,
    beat: Option<thread::JoinHandle<()>>,
    _claim: Claim,
}

impl Drop for Lock {
    fn drop(&mut self) {
        self.stop.take();
        if let Some(beat) = self.beat.take() {
            let _ = beat.join();
        }
    }
}

impl Lock {
    pub(super) fn take(root: &Path, wait: Duration) -> io::Result<Option<Self>> {
        let deadline = Instant::now() + wait;
        let path = root.join(NAME);
        loop {
            match Claim::create(&path) {
                Ok((claim, file)) => {
                    let (stop, rx) = mpsc::channel();
                    let beat = thread::Builder::new()
                        .name("installer-cache".into())
                        .spawn(move || {
                            while rx.recv_timeout(STALE / 4) == Err(mpsc::RecvTimeoutError::Timeout)
                            {
                                let _ = file.set_modified(SystemTime::now());
                            }
                        })?;
                    return Ok(Some(Self {
                        stop: Some(stop),
                        beat: Some(beat),
                        _claim: claim,
                    }));
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
            if clear_stale(root, &path) {
                continue;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Ok(None);
            }
            thread::sleep(remaining.min(Duration::from_millis(25)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sharing_violations_retry_four_times_and_unrelated_io_errors_return_immediately() {
        #[cfg(unix)]
        let code = libc::EBUSY;
        #[cfg(windows)]
        let code = 32;
        let mut calls = 0;
        let result = retry(|| {
            calls += 1;
            if calls <= 4 {
                Err(io::Error::from_raw_os_error(code))
            } else {
                Ok(())
            }
        });
        assert!(result.is_ok());
        assert_eq!(calls, 5);
        let mut calls = 0;
        retry(|| {
            calls += 1;
            Err::<(), _>(io::Error::other("unrelated error"))
        })
        .unwrap_err();
        assert_eq!(calls, 1);
    }
}
