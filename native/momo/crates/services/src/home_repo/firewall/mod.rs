//! Admission policy shared by proposals, document I/O, indexing and Git objects.
//! Refusals may carry a sanitized relative path, never contents or host paths.

mod content;
mod files;
mod report;
#[cfg(test)]
mod tests;

use sha1::{Digest, Sha1};

use super::{Error, Result};
pub use content::private_report;
pub(super) use content::{Redactor, validate_learning, validate_patch, validate_text};
pub(super) use files::{files, read, staged_files, walk, writable_blob, write};
pub use report::Blocked;
pub(super) use report::{Reason, display_path};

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

pub(super) fn check_batch(path: &str, size: usize) -> Result<()> {
    validate_batch(size).map_err(|_| Reason::BatchTooLarge.at(path))
}

pub(super) fn check_text(path: &str, text: &str) -> Result<()> {
    content::check(text).map_err(|reason| reason.at(path))
}

pub(super) fn validate_file(path: &str, bytes: &[u8]) -> Result<()> {
    checked_file(path, bytes).map(|_| ())
}

pub(super) fn checked_file<'a>(path: &str, bytes: &'a [u8]) -> Result<&'a str> {
    check_path(path)?;
    if bytes.len() > FILE_LIMIT {
        return Err(Reason::TooLarge.at(path));
    }
    let text = std::str::from_utf8(bytes).map_err(|_| Reason::InvalidText.at(path))?;
    check_text(path, text)?;
    Ok(text)
}

/// Apply the same rules on every device, even if this disk has no DOS device
/// names, alternate streams, short-name aliases or case folding.
fn component(name: &str) -> std::result::Result<(), Reason> {
    if name.starts_with('.') && !matches!(name, "." | "..") {
        return Err(Reason::Hidden);
    }
    if name.is_empty()
        || name.ends_with('.')
        || name.trim() != name
        || name.contains(['\\', ':', '*', '?', '"', '<', '>', '|'])
        || name
            .chars()
            .any(|c| c.is_control() || content::invisible(c))
    {
        return Err(Reason::InvalidPath);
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
        return Err(Reason::InvalidPath);
    }
    Ok(())
}

pub(super) fn validate_path(path: &str) -> Result<()> {
    check_path(path).map_err(Error::plain)
}

pub(super) fn check_path(path: &str) -> Result<()> {
    if path == ".gitignore" {
        return Ok(());
    }
    if path.len() > 4096 {
        return Err(Reason::InvalidPath.at(path));
    }
    path.split('/')
        .try_for_each(component)
        .map_err(|reason| reason.at(path))?;
    if !path
        .rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("md"))
    {
        return Err(Reason::NotMarkdown.at(path));
    }
    // Paths appear both in published trees and in search results.
    check_text(path, path)
}
