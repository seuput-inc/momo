//! Admission policy shared by proposals, document I/O, indexing and Git objects.
//! Refusals never carry text, paths, credentials or details of the host.

mod content;
mod files;
#[cfg(test)]
mod tests;

use sha1::{Digest, Sha1};

use super::{Error, Result};
pub(super) use content::{validate_patch, validate_text};
pub(super) use files::{files, read, staged_files, writable_blob, write};

pub(super) const FILE_LIMIT: usize = 256 * 1024;
pub(super) const BATCH_LIMIT: usize = 1024 * 1024;

/// Raw Git object id, including Git's type and length prefix. Do not convert line
/// endings or reserialize frontmatter between the comparison and the write.
pub(super) fn blob(bytes: &[u8]) -> String {
    let mut object = Sha1::new();
    object.update(format!("blob {}\0", bytes.len()));
    object.update(bytes);
    momo_base::hex(&object.finalize())
}

pub(super) fn validate_batch(size: usize) -> Result<()> {
    if size > BATCH_LIMIT {
        return Err(Error::TooLarge);
    }
    Ok(())
}

pub(super) fn validate_file(path: &str, bytes: &[u8]) -> Result<()> {
    validate_path(path)?;
    if bytes.len() > FILE_LIMIT {
        return Err(Error::TooLarge);
    }
    validate_text(std::str::from_utf8(bytes).map_err(|_| Error::InvalidPath)?)
}

/// Apply the same rules on every device, even if this disk has no DOS device
/// names, alternate streams, short-name aliases or case folding.
fn component(name: &str) -> Result<()> {
    if name.is_empty()
        || name.starts_with('.')
        || name.ends_with('.')
        || name.trim() != name
        || name.contains(['\\', ':', '*', '?', '"', '<', '>', '|'])
        || name
            .chars()
            .any(|c| c.is_control() || content::invisible(c))
    {
        return Err(Error::InvalidPath);
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_lowercase();
    let port = stem
        .strip_prefix("com")
        .or_else(|| stem.strip_prefix("lpt"));
    if matches!(
        stem.as_str(),
        "con" | "prn" | "nul" | "aux" | "clock$" | "conin$" | "conout$"
    ) || port.is_some_and(|n| n.chars().count() == 1 && "0123456789¹²³".contains(n))
        || stem
            .rsplit_once('~')
            .is_some_and(|(_, n)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(Error::InvalidPath);
    }
    Ok(())
}

pub(super) fn validate_path(path: &str) -> Result<()> {
    if path == ".gitignore" {
        return Ok(());
    }
    if path.len() > 4096
        || !path
            .rsplit_once('.')
            .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("md"))
    {
        return Err(Error::InvalidPath);
    }
    path.split('/').try_for_each(component)?;
    // Paths appear both in published trees and in search results.
    validate_text(path)
}
