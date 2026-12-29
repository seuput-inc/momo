//! File part of an owner-confirmed room move. Paths on the wire are room-relative or
//! bot-relative. Only the local registry selects the actual folders on either computer.
//! Run on the blocking pool with mapped bots quiesced. Publish the room after the files.
//! A retry uses the retained source snapshot, including after the startup room-file sweep.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};

use super::super::fail::{Fail, R, fail};
use super::{bot_files, bot_memory::MEMORY_FILE};
use crate::agentctl::journal::rooms::{FILES_MAX, MESSAGES_KEPT, RoomFile};
use momo_remote::web::uploads;
use sha2::{Digest, Sha256};

#[cfg(test)]
mod tests;

fn io_error(_: std::io::Error) -> Fail {
    Fail::Tool("Could not read or save a room file. Check storage and retry.".into())
}

fn invalid() -> Fail {
    Fail::Tool("The room move contains an unsafe, incomplete or changed file.".into())
}

fn portable(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && !name.ends_with(['.', ' '])
        && !name.contains([':', '/', '\\', '<', '>', '"', '|', '?', '*'])
        && uploads::safe_name(name) == name
}

fn memory_path(rel: &str) -> bool {
    if rel == MEMORY_FILE {
        return true;
    }
    let Some(name) = rel.strip_prefix("memory/") else {
        return false;
    };
    let name = name.strip_prefix("history/").unwrap_or(name);
    portable(name)
        && name.ends_with(".md")
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

fn attachment_path(room: &str, file: &RoomFile) -> R<()> {
    let mut parts = file.path.split('/');
    let (Some(id), Some(upload), Some(name), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(invalid());
    };
    if id != room
        || !portable(id)
        || name != file.name
        || !portable(name)
        || upload.len() != 36
        || !upload.bytes().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == b'-',
            _ => c.is_ascii_hexdigit(),
        })
    {
        return Err(invalid());
    }
    Ok(())
}

// bot_files::inside checks each component before walking it. Check the handle as
// well, including hard links and a final component changed between stat and open.
fn read(root: &Path, rel: &str, limit: usize) -> R<Option<Vec<u8>>> {
    let path = bot_files::inside(root, rel).map_err(|_| invalid())?;
    let mut options = fs::File::options();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(
        &mut options,
        libc::O_NOFOLLOW | libc::O_NONBLOCK,
    );
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::custom_flags(&mut options, 0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    let file = match options.open(&path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io_error(e)),
    };
    let meta = file.metadata().map_err(io_error)?;
    if !meta.is_file() || crate::fs::disk::linked(&meta) {
        return Err(invalid());
    }
    if meta.len() > limit as u64 {
        return Err(too_large());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let entry = bot_files::inside(root, rel)
            .map_err(|_| invalid())?
            .symlink_metadata()
            .map_err(io_error)?;
        if meta.nlink() != 1 || !crate::fs::disk::same_entry(&meta, &entry, "", "") {
            return Err(invalid());
        }
    }
    #[cfg(windows)]
    if crate::sys::file_identity(&file).map_err(io_error)?.2 != 1
        || crate::sys::final_file_path(&file).map_err(io_error)?
            != root.canonicalize().map_err(io_error)?.join(rel)
    {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(io_error)?;
    if bytes.len() as u64 != meta.len() {
        return Err(invalid());
    }
    Ok(Some(bytes))
}

/// No replacement, even when an editor wins the race after preflight. Stage in the
/// same directory so an interrupted write never leaves a truncated destination.
fn publish(root: &Path, rel: &str, bytes: &[u8]) -> R<()> {
    let path = bot_files::prepare_file(root, rel).map_err(|_| invalid())?;
    let parent = path.parent().ok_or_else(invalid)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(io_error)?;
    temp.write_all(bytes).map_err(io_error)?;
    temp.as_file().sync_all().map_err(io_error)?;
    bot_files::inside(root, rel).map_err(|_| invalid())?;
    temp.persist_noclobber(&path)
        .map_err(|e| io_error(e.error))?;
    #[cfg(unix)]
    crate::disk::tree::sync_dir(parent).map_err(io_error)?;
    Ok(())
}

// The host splits the 128 MiB snapshot into 2 MiB parts. At most 32 MiB of
// raw files leaves room for base64 expansion, room history and board records.
const MAX_BYTES: usize = 32 * 1024 * 1024;
// A full journal must not consume the allowance for small memory files.
const MAX_FILES: usize = MESSAGES_KEPT * FILES_MAX + 4096;

fn too_large() -> Fail {
    Fail::Tool(format!(
        "The room transfer allows up to {MAX_FILES} files and {MAX_BYTES} bytes in total. Each memory file may contain up to {} bytes.",
        bot_files::FILE_MAX
    ))
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Bundle {
    room: String,
    entries: Vec<Entry>,
    digest: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    // None is a post attachment. A bot is always named by its source ID.
    bot: Option<String>,
    path: String,
    data: String,
}

// Bind the manifest to the journal metadata and source identities, including
// mapped bots with empty memories. Never serialize either host's local paths.
fn digest(
    room: &str,
    files: &BTreeMap<&str, &RoomFile>,
    bots: &Folders,
    entries: &[Entry],
) -> R<String> {
    let ids: Vec<_> = bots.keys().collect();
    // Hash the same JSON without another full copy of the encoded files.
    struct Writer(Sha256);
    impl Write for Writer {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.update(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut writer = Writer(Sha256::new());
    serde_json::to_writer(&mut writer, &(room, files, ids, entries)).map_err(|_| invalid())?;
    Ok(crate::hex(&writer.0.finalize()))
}

fn check_content(path: &str, bytes: &[u8], memory: bool) -> R<()> {
    let name = path
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let extension = name.rsplit('.').next().unwrap_or_default();
    if matches!(
        extension,
        "db" | "sqlite" | "sqlite3" | "pem" | "pfx" | "p12" | "key" | "env"
    ) || matches!(
        name.as_str(),
        "credentials.json"
            | "auth.json"
            | "settings.json"
            | "config.json"
            | "id_rsa"
            | "id_ed25519"
    ) || bytes.starts_with(b"SQLite format 3\0")
    {
        return Err(invalid());
    }
    match std::str::from_utf8(bytes) {
        Ok(text)
            if (!memory || !text.contains('\0')) && crate::redact::secret_like(text) == text =>
        {
            Ok(())
        }
        Err(_) if !memory => Ok(()),
        _ => fail("A room file contains invalid memory text or possible credentials."),
    }
}

// The room journal reclaims an entire upload directory when its post
// expires. Never let another file become subject to that cleanup.
fn check_upload(root: &Path, rel: &str) -> R<()> {
    let (upload, name) = rel.rsplit_once('/').ok_or_else(invalid)?;
    let dir = bot_files::inside_dir(root, upload).map_err(|_| invalid())?;
    match fs::read_dir(dir) {
        Ok(entries) => {
            for child in entries {
                if child.map_err(io_error)?.file_name() != name {
                    return fail("The destination upload folder contains another file.");
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(io_error(e)),
    }
    Ok(())
}

fn references<'a>(room: &str, files: &'a [RoomFile]) -> R<BTreeMap<&'a str, &'a RoomFile>> {
    let mut refs = BTreeMap::new();
    let mut uploads = BTreeSet::new();
    for file in files {
        attachment_path(room, file)?;
        if let Some(previous) = refs.insert(file.path.as_str(), file) {
            if previous != file {
                return Err(invalid());
            }
        } else if !uploads.insert(
            file.path
                .rsplit_once('/')
                .ok_or_else(invalid)?
                .0
                .to_ascii_lowercase(),
        ) {
            return Err(invalid());
        }
    }
    Ok(refs)
}

fn memory_paths(root: &Path) -> R<Vec<String>> {
    let mut paths = Vec::new();
    let main = bot_files::inside(root, MEMORY_FILE).map_err(|_| invalid())?;
    if main.try_exists().map_err(io_error)? {
        paths.push(MEMORY_FILE.to_owned());
    }
    for dir in ["memory", "memory/history"] {
        let folder = bot_files::inside_dir(root, dir).map_err(|_| invalid())?;
        let entries = match fs::read_dir(folder) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(io_error(e)),
        };
        for entry in entries {
            let name = entry.map_err(io_error)?.file_name();
            let Some(name) = name.to_str().filter(|n| n.ends_with(".md")) else {
                continue;
            };
            let path = format!("{dir}/{name}");
            if !memory_path(&path) {
                return Err(invalid());
            }
            if paths.len() == MAX_FILES {
                return Err(too_large());
            }
            paths.push(path);
        }
    }
    paths.sort();
    Ok(paths)
}

type Folders = BTreeMap<String, PathBuf>;

fn check_folders(bots: &Folders) -> R<()> {
    let mut seen = BTreeSet::new();
    for (id, folder) in bots {
        if !portable(id)
            || !bot_files::real_bot_folder(folder)
            || !seen.insert(folder.canonicalize().map_err(io_error)?)
        {
            return fail("A mapped bot folder is missing, linked or shared.");
        }
    }
    Ok(())
}

pub(super) fn export(room: &str, root: &Path, files: &[RoomFile], bots: &Folders) -> R<Bundle> {
    check_folders(bots)?;
    let mut entries = Vec::new();
    let refs = references(room, files)?;
    // A bad or oversized reference near the end of a room should fail before
    // any of its attachments are opened or encoded.
    refs.values().try_fold(MAX_BYTES as u64, |left, file| {
        left.checked_sub(file.size).ok_or_else(too_large)
    })?;
    let mut left = MAX_BYTES;
    let mut add = |bot: Option<&String>, folder: &Path, path: &str, size: Option<u64>| -> R<()> {
        if entries.len() == MAX_FILES {
            return Err(too_large());
        }
        let limit = if bot.is_some() {
            left.min(bot_files::FILE_MAX)
        } else {
            left
        };
        let bytes = read(folder, path, limit)?.ok_or_else(invalid)?;
        if size.is_some_and(|n| n != bytes.len() as u64) {
            return Err(invalid());
        }
        check_content(path, &bytes, bot.is_some())?;
        left -= bytes.len();
        entries.push(Entry {
            bot: bot.cloned(),
            path: path.to_owned(),
            data: STANDARD.encode(bytes),
        });
        Ok(())
    };
    for (path, file) in &refs {
        add(None, root, path, Some(file.size))?;
    }
    for (id, folder) in bots {
        for path in memory_paths(folder)? {
            add(Some(id), folder, &path, None)?;
        }
    }
    Ok(Bundle {
        room: room.to_owned(),
        digest: digest(room, &refs, bots, &entries)?,
        entries,
    })
}

// Bot settings exposes topics directly under memory/. A conflicting main
// memory or topic stays readable there without changing the receiving bot's
// own instructions. Keep historical files under history/ as before. The key
// depends on the source identity and relative path, never the display name
// or content, so a changed file at the retry destination blocks publication.
fn transferred_memory(room: &str, id: &str, path: &str) -> String {
    let key = crate::sha256_hex(format!("{room}\0{id}\0{path}").as_bytes());
    let dir = if path.starts_with("memory/history/") {
        "memory/history"
    } else {
        "memory"
    };
    // The allowlist above restricts topic names to ASCII.
    let name = path.rsplit('/').next().unwrap_or(path);
    let suffix = &name[name.len().saturating_sub(80)..];
    format!("{dir}/transfer-{}-{suffix}", &key[..24])
}

/// 'bots' maps source bot IDs to **local** destination folders. Validate the
/// complete set before publishing anything, even during a confirmed retry.
pub(super) fn apply(
    room: &str,
    root: &Path,
    files: &[RoomFile],
    bots: &Folders,
    bundle: &Bundle,
    commit: bool,
) -> R<()> {
    check_folders(bots)?;
    let mut refs = references(room, files)?;
    let mut seen = BTreeSet::new();
    let mut destinations = BTreeSet::new();
    let mut pending = Vec::new();
    let mut left = MAX_BYTES;
    if bundle.entries.len() > MAX_FILES {
        return Err(too_large());
    }
    if bundle.room != room || digest(room, &refs, bots, &bundle.entries)? != bundle.digest {
        return Err(invalid());
    }
    for entry in &bundle.entries {
        let path = entry.path.as_str();
        let (folder, size, limit) = match &entry.bot {
            Some(id) if memory_path(path) && seen.insert((id, path.to_ascii_lowercase())) => (
                bots.get(id).ok_or_else(invalid)?.as_path(),
                None,
                left.min(bot_files::FILE_MAX),
            ),
            Some(_) => return Err(invalid()),
            None => {
                let file = refs.remove(path).ok_or_else(invalid)?;
                check_upload(root, path)?;
                (root, Some(file.size), left)
            }
        };
        if entry.data.len() > limit.div_ceil(3) * 4 {
            return Err(invalid());
        }
        let bytes = STANDARD.decode(&entry.data).map_err(|_| invalid())?;
        if bytes.len() > limit || size.is_some_and(|n| n != bytes.len() as u64) {
            return Err(invalid());
        }
        left -= bytes.len();
        check_content(path, &bytes, entry.bot.is_some())?;
        // Never include the local folder or either file's contents in a peer
        // response. The owner knows the source ID from the approved mapping.
        let conflict = || {
            let item = match &entry.bot {
                Some(id) => format!("memory {path} mapped from {id}"),
                None => format!("attachment {path}"),
            };
            Fail::Tool(format!(
                "Check destination {}. It differs or cannot be verified. Momo will not overwrite it.",
                crate::redact::secret_like(&item)
            ))
        };
        let mut destination = path.to_owned();
        let mut existing = read(
            folder,
            path,
            if entry.bot.is_some() {
                bot_files::FILE_MAX
            } else {
                limit
            },
        )
        .map_err(|_| conflict())?;
        if let Some(id) = &entry.bot {
            if existing.as_ref().is_some_and(|old| old != &bytes) {
                destination = transferred_memory(room, id, path);
                existing =
                    read(folder, &destination, bot_files::FILE_MAX).map_err(|_| conflict())?;
            }
            if !destinations.insert((id, destination.to_ascii_lowercase())) {
                return Err(conflict());
            }
        }
        match existing {
            None => pending.push((folder, destination, bytes)),
            Some(old) if old == bytes => {}
            Some(_) => return Err(conflict()),
        }
    }
    if !refs.is_empty() {
        return Err(invalid());
    }
    if commit {
        if !files.is_empty() {
            crate::disk::tree::make_dirs(root, 0o700).map_err(|_| invalid())?;
        }
        // A topic is available by the time MEMORY.md can refer to it.
        pending.sort_by_key(|(_, path, _)| *path == MEMORY_FILE);
        for (folder, path, bytes) in pending {
            publish(folder, &path, &bytes)?;
        }
    }
    Ok(())
}

// Unlike a shareable package, a move cannot silently omit unreadable or
// over-limit skills. Only the bot's own SKILL.md files travel. Project skills
// come from the explicitly selected project on the receiving computer.
fn skill_path(path: &str) -> bool {
    path.strip_prefix("skills/")
        .and_then(|path| path.strip_suffix("/SKILL.md"))
        .is_some_and(portable)
}

fn check_identity(path: &str, text: &str) -> R<()> {
    if !(path == "SOUL.md" || skill_path(path))
        || text.len() > bot_files::FILE_MAX
        || super::bot_package::secret_like(text)
    {
        return Err(invalid());
    }
    check_content(path, text.as_bytes(), true)
}

pub(super) fn identity_files(folder: &Path) -> R<BTreeMap<String, String>> {
    let mut files = BTreeMap::new();
    let mut left = MAX_BYTES;
    let mut names = BTreeSet::new();
    let mut include = |source: &str, destination: String| -> R<()> {
        if !names.insert(destination.to_lowercase()) || files.len() >= MAX_FILES {
            return fail("The bot has conflicting skill names or too many files.");
        }
        let bytes = read(folder, source, left.min(bot_files::FILE_MAX))?.ok_or_else(invalid)?;
        left -= bytes.len();
        let text = String::from_utf8(bytes).map_err(|_| invalid())?;
        check_identity(&destination, &text)?;
        files.insert(destination, text);
        Ok(())
    };
    if bot_files::inside(folder, "SOUL.md")?
        .try_exists()
        .map_err(io_error)?
    {
        include("SOUL.md", "SOUL.md".into())?;
    }
    for root in crate::paths::bot_skill_dirs(folder) {
        let rel = root
            .strip_prefix(folder)
            .map_err(|_| invalid())?
            .to_string_lossy()
            .replace('\\', "/");
        let root = bot_files::inside_dir(folder, &rel)?;
        let entries = match fs::read_dir(root) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            other => other.map_err(io_error)?,
        };
        for entry in entries {
            let entry = entry.map_err(io_error)?;
            let name = entry.file_name().into_string().map_err(|_| invalid())?;
            if !portable(&name) {
                return Err(invalid());
            }
            let dir = bot_files::inside_dir(folder, &format!("{rel}/{name}"))?;
            for part in fs::read_dir(dir).map_err(io_error)? {
                if part.map_err(io_error)?.file_name() != "SKILL.md" {
                    return fail(
                        "A bot skill has additional files. No files were omitted or transferred.",
                    );
                }
            }
            include(
                &format!("{rel}/{name}/SKILL.md"),
                format!("skills/{name}/SKILL.md"),
            )?;
        }
    }
    Ok(files)
}

pub(super) fn install_identity(
    folder: &Path,
    files: &BTreeMap<String, String>,
    commit: bool,
) -> R<()> {
    let mut names = BTreeSet::new();
    let mut pending = Vec::new();
    let mut left = MAX_BYTES;
    for (path, text) in files {
        if !names.insert(path.to_lowercase()) || names.len() > MAX_FILES {
            return Err(invalid());
        }
        left = left.checked_sub(text.len()).ok_or_else(too_large)?;
        check_identity(path, text)?;
        match read(folder, path, bot_files::FILE_MAX)? {
            Some(current) if current == text.as_bytes() => {}
            Some(_) => return fail("A bot file already exists with different contents."),
            None => pending.push((path, text)),
        }
    }
    if commit {
        for (path, text) in pending {
            publish(folder, path, text.as_bytes())?;
        }
        if identity_files(folder)? != *files {
            return fail("The bot's files changed during installation.");
        }
    }
    Ok(())
}
