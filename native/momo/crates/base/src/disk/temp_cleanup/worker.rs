//! Slot layout issued by agent/src/agent/worker_scratch.rs. Never accept
//! MOMO_SCRATCH_DIR or any other client-provided path as proof.
use std::{fs, path::Path};

pub const ROOT: &str = "momo-worker-scratch";
pub const RANDOM: usize = 20;

pub fn private_root(path: &Path) -> bool {
    let valid_root = path.file_name().is_some_and(|name| name == ROOT)
        && fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && !crate::fs::disk::linked(&m))
        && fs::canonicalize(path).is_ok_and(|real| real == path);
    #[cfg(windows)]
    {
        valid_root
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if !valid_root {
            return false;
        }
        #[cfg(target_os = "macos")]
        let uid = crate::sys::own_uid();
        #[cfg(not(target_os = "macos"))]
        let Ok(uid) = fs::metadata("/proc/self").map(|m| m.uid()) else {
            return false;
        };
        fs::symlink_metadata(path).is_ok_and(|m| m.uid() == uid && m.mode() & 0o077 == 0)
    }
}

pub fn owner(slot: &Path) -> Option<u32> {
    let (id, nonce) = slot.file_name()?.to_str()?.split_once('-')?;
    let pid = id.parse::<u32>().ok()?;
    (pid != 0
        && id == pid.to_string()
        && nonce.len() == RANDOM
        && nonce.bytes().all(|b| b.is_ascii_alphanumeric()))
    .then_some(pid)
}

pub(super) fn abandoned(slot: &Path) -> bool {
    let Some(pid) = owner(slot) else { return false };
    if pid == std::process::id() {
        return false;
    }
    #[cfg(unix)]
    {
        crate::sys::group_empty(pid).is_ok_and(|empty| empty) && !crate::sys::alive(pid)
    }
    #[cfg(windows)]
    {
        matches!(crate::sys::process_started_ms(pid), Ok(None))
    }
}
