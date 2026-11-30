//! What Momo left in the system's temp folder and no longer uses (after Orca's temp sweeps,
//! `src/main/ipc/runtime-transfers/runtime-upload-temp-sweep.ts` and `src/main/plugins/installation/
//! plugin-git-temp-sweep.ts` at d75eb51c, MIT; adapted): only names Momo itself makes, each past an age floor, never
//! through a link, and nothing kept of what goes.
//!
//! - `momo-archive-<32 hex>`: a session dump's private folder (`archive.rs`), discarded after the save; one an ended
//!   app never discarded goes after an hour.
//! - `momo-isolated-<uuid>.log`: the log of a command the setup supervisor ran isolated (`setup/supervisor.ts`); a
//!   running command keeps writing it, so it goes after a day without a write.

use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use serde::Serialize;

use super::tree::remove;
use crate::server::{Registry, Reply, Scope};

const ARCHIVE_AGE: Duration = Duration::from_secs(60 * 60);
const ISOLATED_LOG_AGE: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Serialize, Debug, Default, PartialEq)]
pub struct Swept {
    pub removed: usize,
    pub bytes: u64,
}

fn hex(text: &str, len: usize) -> bool {
    text.len() == len && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn uuid(text: &str) -> bool {
    let parts: Vec<&str> = text.split('-').collect();
    parts.len() == 5
        && parts
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(part, len)| part.len() == len && part.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Which age floor a temp entry's name asks, and whether it must be a folder; none for a name Momo does not make.
fn rule(name: &str) -> Option<(Duration, bool)> {
    if let Some(id) = name.strip_prefix("momo-archive-") {
        return hex(id, 32).then_some((ARCHIVE_AGE, true));
    }
    let id = name.strip_prefix("momo-isolated-")?.strip_suffix(".log")?;
    uuid(id).then_some((ISOLATED_LOG_AGE, false))
}

fn size(path: &Path) -> u64 {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => fs::read_dir(path)
            .map(|entries| entries.flatten().map(|entry| size(&entry.path())).sum())
            .unwrap_or(0),
        Ok(meta) => meta.len(),
        Err(_) => 0,
    }
}

/// Sweeps `temp` (the system's temp folder) as of `now`.
pub fn sweep(temp: &Path, now: SystemTime, scope: &Scope) -> Swept {
    let mut swept = Swept::default();
    let Ok(entries) = fs::read_dir(temp) else {
        return swept;
    };
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Some((floor, folder)) = rule(&name) else {
            continue;
        };
        let path = entry.path();
        // The entry's own metadata: a link (or junction) is never followed, and never what a rule names.
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || meta.is_dir() != folder || (!folder && !meta.is_file())
        {
            continue;
        }
        let age = meta
            .modified()
            .ok()
            .and_then(|at| now.duration_since(at).ok())
            .unwrap_or_default();
        if age < floor {
            continue;
        }
        let bytes = size(&path);
        let gone = if folder {
            remove(&path, true, scope).is_ok()
        } else {
            fs::remove_file(&path).is_ok()
        };
        if gone {
            swept.removed += 1;
            swept.bytes += bytes;
        }
    }
    swept
}

pub(super) fn register(registry: &mut Registry) {
    registry.add("disk.sweepTemp", |call| {
        Box::pin(async move {
            let scope = call.scope.clone();
            let swept = crate::git::read::blocking(move || {
                sweep(&std::env::temp_dir(), SystemTime::now(), &scope)
            })
            .await?;
            Reply::json(&swept)
        })
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> std::path::PathBuf {
        let root =
            std::env::temp_dir().join(format!("momo-tempsweep-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn names_only_what_momo_makes() {
        assert_eq!(
            rule(&format!("momo-archive-{}", "a".repeat(32))),
            Some((ARCHIVE_AGE, true))
        );
        assert_eq!(
            rule("momo-isolated-123e4567-e89b-12d3-a456-426614174000.log"),
            Some((ISOLATED_LOG_AGE, false))
        );
        for other in [
            "momo-archive-xyz",
            &format!("momo-archive-{}", "A".repeat(32)),
            "momo-isolated-notauuid.log",
            "momo-isolated-123e4567-e89b-12d3-a456-426614174000.txt",
            "momo-accounts",
            "momo-scratch",
            "someone-else",
        ] {
            assert_eq!(rule(other), None, "{other}");
        }
    }

    #[test]
    fn removes_old_archives_and_logs_and_keeps_young_ones_and_anything_else() {
        let root = temp("sweep");
        let archive = root.join(format!("momo-archive-{}", "b".repeat(32)));
        fs::create_dir_all(&archive).unwrap();
        fs::write(archive.join("momo-dump-x.zip"), b"zip bytes").unwrap();
        let log = root.join("momo-isolated-123e4567-e89b-12d3-a456-426614174000.log");
        fs::write(&log, b"log").unwrap();
        let other = root.join("momo-accounts");
        fs::create_dir_all(&other).unwrap();
        // A file under an archive's name, and a folder under a log's: neither is what the rule names.
        let wrong = root.join(format!("momo-archive-{}", "c".repeat(32)));
        fs::write(&wrong, b"x").unwrap();
        let scope = Scope::detached();
        let now = SystemTime::now();
        assert_eq!(
            sweep(&root, now + Duration::from_secs(60), &scope),
            Swept::default()
        );
        let hours = sweep(&root, now + Duration::from_secs(2 * 60 * 60), &scope);
        assert_eq!(hours.removed, 1);
        assert_eq!(hours.bytes, 9);
        assert!(!archive.exists());
        assert!(log.exists());
        let day = sweep(&root, now + Duration::from_secs(25 * 60 * 60), &scope);
        assert_eq!(day.removed, 1);
        assert!(!log.exists());
        assert!(other.exists() && wrong.exists());
        fs::remove_dir_all(&root).ok();
    }
}
