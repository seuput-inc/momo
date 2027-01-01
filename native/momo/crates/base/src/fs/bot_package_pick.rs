//! A native picker or authenticated web directory listing may offer a file. A bot command can only take it.
use std::collections::VecDeque;
use std::fs::File;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Deserialize;

use super::error::{Codes, NodeError};
use crate::server::{Call, Fault, Reply};

struct Pick {
    caller: String,
    id: String,
    issued: Instant,
    file: File,
}

// Keep the open file, not its path: replacing the listed file cannot redirect an outstanding selection.
static PICKS: Mutex<VecDeque<Pick>> = Mutex::new(VecDeque::new());
const TTL: Duration = Duration::from_secs(300);

/// `path` opened as a regular file, never through a link or reparse point put in its place.
pub fn regular_file(path: &Path) -> Result<File, Fault> {
    let io_fault =
        |error, op| NodeError::new(&error, op, Some(&path.to_string_lossy())).fault(Codes::None);
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(
        &mut options,
        libc::O_NOFOLLOW | libc::O_NONBLOCK,
    );
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::custom_flags(&mut options, 0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    let file = options.open(path).map_err(|e| io_fault(e, "open"))?;
    let meta = file.metadata().map_err(|e| io_fault(e, "fstat"))?;
    #[cfg(windows)]
    let reparse = std::os::windows::fs::MetadataExt::file_attributes(&meta) & 0x400 != 0;
    #[cfg(not(windows))]
    let reparse = meta.is_symlink();
    if !meta.is_file() || reparse {
        return Err(Fault::new("invalid_params", "Not a regular file"));
    }
    Ok(file)
}

pub fn offer(caller: &str, path: &Path) -> Result<String, Fault> {
    let file = regular_file(path)?;
    let mut bytes = [0; 16];
    crate::sys::random(&mut bytes).map_err(Fault::io)?;
    let id = crate::hex(&bytes);
    let mut picks = PICKS.lock().unwrap();
    picks.retain(|p| p.caller != caller && p.issued.elapsed() < TTL);
    if picks.len() == 64 {
        picks.pop_front();
    }
    picks.push_back(Pick {
        caller: caller.to_owned(),
        id: id.clone(),
        issued: Instant::now(),
        file,
    });
    Ok(id)
}

pub fn take(caller: &str, id: &str) -> Option<File> {
    let mut picks = PICKS.lock().unwrap();
    let index = picks
        .iter()
        .position(|p| p.caller == caller && p.id == id)?;
    let pick = picks.remove(index)?;
    (pick.issued.elapsed() < TTL).then_some(pick.file)
}

pub(super) fn native(call: Call) -> Result<Reply, Fault> {
    #[derive(Deserialize)]
    struct Params {
        caller: String,
        file: std::path::PathBuf,
    }
    let p: Params = call.params()?;
    Reply::json(&offer(&p.caller, &p.file)?)
}
