//! Preserve stock's request across a cancelled account addition. Never transfer
//! an email: google-ai-ultra.ts turns it into login_hint for the next person.
use std::fs;
use std::io::Read;
use std::path::Path;
use std::time::Duration;

use crate::accounts::omp_policy::profile_db;
use crate::disk::tree::write_durable_bytes;

const MARKER: &str = "google-ai-ultra-reconsent.json";
const PENDING: &str = ".google-ai-ultra-reconsent.json";
const TTL: Duration = Duration::from_secs(30 * 60);
const LIMIT: u64 = 4096;
// Stock writes compact JSON on a new failure. A trailing newline makes our
// empty seed recognizable if the dialog closes before another attempt.
const SEED: &[u8] = b"{}\n";

fn fresh_request(path: &Path) -> bool {
    read_request(path).is_some_and(|body| body != SEED)
}

fn read_request(path: &Path) -> Option<Vec<u8>> {
    if !fs::symlink_metadata(path).ok()?.is_file() {
        return None;
    }
    let file = fs::File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > LIMIT || meta.modified().ok()?.elapsed().ok()? >= TTL {
        return None;
    }
    let mut body = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut body).ok()?;
    if body.len() as u64 > LIMIT {
        return None;
    }
    let serde_json::Value::Object(fields) = serde_json::from_slice(&body).ok()? else {
        return None;
    };
    match fields.len() {
        0 => Some(body),
        1 if fields.get("email")?.is_string() => Some(body),
        _ => None,
    }
}

// No database on a new profile is normal. An unreadable or locked one is
// never evidence that this profile was unauthenticated.
fn credentials(dir: &Path) -> Option<(bool, bool)> {
    if let Err(err) = fs::symlink_metadata(dir.join("agent.db")) {
        return (err.kind() == std::io::ErrorKind::NotFound).then_some((false, false));
    }
    profile_db(dir)?.query_row(
        "SELECT EXISTS(SELECT 1 FROM auth_credentials),
                EXISTS(SELECT 1 FROM auth_credentials WHERE provider = 'google-ai-ultra' AND disabled_cause IS NULL)",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    ).ok()
}

// Called only for verified isolated OMP directories, under cleanup_lock.
pub(super) fn preserve(dir: &Path) {
    let pending = dir.with_file_name(PENDING);
    let marker = dir.join(MARKER);
    if fs::symlink_metadata(&marker).is_err() && fs::symlink_metadata(&pending).is_err() {
        return;
    }
    match credentials(dir) {
        Some((_, true)) => {
            let _ = fs::remove_file(pending);
        }
        Some((false, false)) if fresh_request(&marker) => {
            if write_durable_bytes(&pending, b"{}", Some(0o600), 0o700).is_ok() {
                // A deferred deletion must not publish the same failure again.
                let _ = fs::remove_file(marker);
            }
        }
        _ => {}
    }
}

pub(super) fn seed(dir: &Path) {
    let pending = dir.with_file_name(PENDING);
    let fresh = read_request(&pending).is_some();
    // Claim it before seeding. Never move or copy user-controlled contents.
    if fs::remove_file(pending).is_ok() && fresh {
        let _ = write_durable_bytes(&dir.join(MARKER), SEED, Some(0o600), 0o700);
    }
}

// A second open dialog may finish while the previous one's request is pending.
pub(super) fn clear_after_login(dir: &Path) {
    let pending = dir.with_file_name(PENDING);
    if fs::symlink_metadata(&pending).is_ok() && matches!(credentials(dir), Some((_, true))) {
        let _ = fs::remove_file(pending);
    }
}
