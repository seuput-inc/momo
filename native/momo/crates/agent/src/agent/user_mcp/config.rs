//! Shared native MCP configuration access for Settings and managed workspace moves.
//! A failed change is never replayed after the caller has rolled back.
use super::native_directory as safe_dir;
use crate::server::Fault;
use serde_json::{Value, json};
use std::{fs, path::Path, sync::Mutex};

type R<T> = Result<T, Fault>;

pub fn invalid(message: &str) -> Fault {
    Fault::new("invalid_mcp", message.to_owned())
}

pub fn document(path: &Path) -> R<Value> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(json!({})),
        Ok(m) if m.is_file() && !crate::fs::disk::linked(&m) && m.len() <= 4 * 1024 * 1024 => {}
        _ => return Err(invalid("Cannot read MCP configuration.")),
    }
    fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(s.trim_start_matches('\u{feff}')).ok())
        .filter(Value::is_object)
        .ok_or_else(|| invalid("Invalid MCP configuration. Check the JSON file."))
}

pub fn read(root: &Path, file: &str) -> R<Value> {
    if !safe_dir(root) {
        return Err(invalid("Unsafe Momo configuration folder."));
    }
    document(&root.join(file))
}

pub fn update(root: &Path, file: &str, apply: impl FnOnce(&mut Value) -> R<()>) -> R<()> {
    update_if(root, file, |doc| apply(doc).map(|()| true))
}

/// Share Settings' writer lock. A no-op leaves the original bytes alone and
/// never creates a document or enqueues a later save.
pub fn update_if(root: &Path, file: &str, apply: impl FnOnce(&mut Value) -> R<bool>) -> R<()> {
    static WRITE: Mutex<()> = Mutex::new(());
    let _guard = WRITE.lock().unwrap_or_else(|p| p.into_inner());
    let mut doc = read(root, file)?;
    if !apply(&mut doc)? {
        return Ok(());
    }
    let body =
        serde_json::to_vec_pretty(&doc).map_err(|_| invalid("Cannot encode MCP configuration."))?;
    if body.len() > 4 * 1024 * 1024 {
        return Err(invalid("MCP configuration is too large."));
    }
    let saved = momo_base::disk::tree::write_atomic_if(
        &root.join(file),
        &body,
        Some(0o600),
        0o700,
        &|| safe_dir(root),
    )?;
    if !saved {
        return Err(invalid("The Momo configuration folder changed."));
    }
    Ok(())
}
