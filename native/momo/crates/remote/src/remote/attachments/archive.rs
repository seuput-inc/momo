use super::{
    Entry, Offer, Omissions, Refusal, Totals,
    files::{Dir, stamp},
    selection::{PATH_BUDGET, portable},
};
use momo_base::relock::Relock;
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs::File,
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::Path,
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
};
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

const MANIFEST: &str = "manifest.ndjson";
const LINE_LIMIT: u64 = 2 * 65536 + 256;

/// The anonymous file closes on drop. The sender must keep it through all
/// retries and seek to the receiver's acknowledged compressed offset.
pub struct Packed {
    pub id: String,
    pub destination: String,
    pub offer: Offer,
    pub archive: tokio::fs::File,
}

static TEMP_RESERVED: Mutex<u64> = Mutex::new(0);

struct Reservation<'a> {
    held: &'a Mutex<u64>,
    bytes: u64,
}

impl<'a> Reservation<'a> {
    fn take(
        held: &'a Mutex<u64>,
        totals: Totals,
        path_bytes: u64,
        space: impl FnOnce() -> Option<(u64, u64)>,
    ) -> Result<Self, Refusal> {
        // Charge the uncompressed input plus deflate expansion, the two
        // ZIP names, manifest lines and per-entry headers. After finish the
        // still-open archive is already reflected in the volume's free bytes.
        let required = totals.bytes
            + totals.bytes.div_ceil(100)
            + 4 * path_bytes
            + 1024 * (totals.entries + 1);
        let mut total = held.relock();
        let volume = space().ok_or(Refusal::TemporarySpaceUnknown { required })?;
        super::check_space(volume, *total, required)?;
        *total += required;
        Ok(Self {
            held,
            bytes: required,
        })
    }
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        *self.held.relock() -= self.bytes;
    }
}

pub(super) struct Writer {
    zip: ZipWriter<File>,
    _reservation: Reservation<'static>,
}

fn options() -> SimpleFileOptions {
    SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .large_file(true)
}

impl Writer {
    pub fn new(totals: Totals, path_bytes: u64) -> Result<Self, Refusal> {
        let temp = std::env::temp_dir();
        let reservation = Reservation::take(&TEMP_RESERVED, totals, path_bytes, || {
            crate::disk::volume_space(&temp)
        })?;
        Ok(Self {
            zip: ZipWriter::new(tempfile::tempfile_in(&temp)?),
            _reservation: reservation,
        })
    }
    pub fn directory(&mut self, path: &str) -> Result<(), Refusal> {
        self.zip
            .add_directory(format!("payload/{path}/"), SimpleFileOptions::default())?;
        Ok(())
    }
    pub fn file(&mut self, path: &str, file: File, bytes: u64) -> Result<String, Refusal> {
        self.zip.start_file(format!("payload/{path}"), options())?;
        copy_exact(file, &mut self.zip, bytes, Refusal::SourceChanged)
    }
    pub fn finish(
        mut self,
        entries: Vec<Entry>,
        totals: Totals,
        omitted: Omissions,
        id: String,
        destination: String,
    ) -> Result<Packed, Refusal> {
        self.zip.start_file(MANIFEST, options())?;
        for entry in entries {
            serde_json::to_writer(&mut self.zip, &entry).map_err(|_| Refusal::Io)?;
            self.zip.write_all(b"\n")?;
        }
        let mut file = self.zip.finish()?;
        let archive_bytes = file.metadata()?.len();
        file.rewind()?;
        let sha256 = copy_exact(&mut file, io::sink(), archive_bytes, Refusal::Integrity)?;
        file.rewind()?;
        let offer = Offer {
            totals,
            omitted,
            archive_bytes,
            sha256,
        };
        Ok(Packed {
            id,
            destination,
            offer,
            archive: tokio::fs::File::from_std(file),
        })
    }
}

/// Never write the sentinel byte, even if the archive understated its size.
fn copy_exact(
    mut reader: impl Read,
    mut output: impl Write,
    mut left: u64,
    mismatch: Refusal,
) -> Result<String, Refusal> {
    let mut digest = Sha256::new();
    let mut buf = [0; 64 * 1024];
    while left > 0 {
        let want = left.min(buf.len() as u64) as usize;
        let n = reader.read(&mut buf[..want])?;
        if n == 0 {
            return Err(mismatch);
        }
        output.write_all(&buf[..n])?;
        digest.update(&buf[..n]);
        left -= n as u64;
    }
    if reader.read(&mut [0])? != 0 {
        return Err(mismatch);
    }
    Ok(crate::hex(&digest.finalize()))
}

impl From<zip::result::ZipError> for Refusal {
    fn from(_: zip::result::ZipError) -> Self {
        Self::InvalidManifest
    }
}

// V1 writes no archive comment. Bound the central directory before letting
// the ZIP reader allocate its index, including when it uses ZIP64 counts.
fn index(file: &mut File, count: u64) -> Result<(), Refusal> {
    let mut tail = [0; 22];
    file.seek(SeekFrom::End(-22))?;
    file.read_exact(&mut tail)?;
    if &tail[..4] != b"PK\x05\x06" || tail[20..] != [0, 0] {
        return Err(Refusal::InvalidManifest);
    }
    let mut entries = u16::from_le_bytes(tail[10..12].try_into().unwrap()) as u64;
    let mut size = u32::from_le_bytes(tail[12..16].try_into().unwrap()) as u64;
    let mut offset = u32::from_le_bytes(tail[16..20].try_into().unwrap()) as u64;
    let mut end = file.stream_position()? - 22;
    if entries == 65535 || size == u32::MAX as u64 || offset == u32::MAX as u64 {
        let mut record = [0; 76];
        file.seek(SeekFrom::End(-98))?;
        file.read_exact(&mut record)?;
        if &record[..4] != b"PK\x06\x06" || &record[56..60] != b"PK\x06\x07" {
            return Err(Refusal::InvalidManifest);
        }
        let value = |at: usize| u64::from_le_bytes(record[at..at + 8].try_into().unwrap());
        entries = value(32);
        size = value(40);
        offset = value(48);
        end -= 76;
        if value(64) != end {
            return Err(Refusal::InvalidManifest);
        }
    }
    if entries != count
        || size > PATH_BUDGET as u64 + 256 * count
        || offset.checked_add(size) != Some(end)
    {
        return Err(Refusal::InvalidManifest);
    }
    file.rewind()?;
    Ok(())
}

fn manifest(zip: &mut ZipArchive<BufReader<File>>, offer: &Offer) -> Result<Vec<Entry>, Refusal> {
    let file = zip.by_name(MANIFEST)?;
    let limit = PATH_BUDGET as u64 * 2 + 256 * offer.totals.entries;
    if file.size() > limit || !file.is_file() || file.is_symlink() {
        return Err(Refusal::InvalidManifest);
    }
    let size = file.size();
    let mut reader = BufReader::new(file.take(size + 1));
    let mut entries = Vec::new();
    let mut names = HashSet::new();
    let mut totals = Totals::default();
    let mut read = 0;
    let mut line = Vec::new();
    loop {
        line.clear();
        let n = reader
            .by_ref()
            .take(LINE_LIMIT)
            .read_until(b'\n', &mut line)?;
        if n == 0 {
            break;
        }
        read += n as u64;
        if n as u64 == LINE_LIMIT || read > size || totals.entries >= offer.totals.entries {
            return Err(Refusal::InvalidManifest);
        }
        let entry: Entry = serde_json::from_slice(&line).map_err(|_| Refusal::InvalidManifest)?;
        totals.add(&entry)?;
        let (Entry::Directory { path } | Entry::File { path, .. }) = &entry;
        if !names.insert(portable(path)?) {
            return Err(Refusal::NameCollision);
        }
        entries.push(entry);
    }
    if read != size {
        return Err(Refusal::Integrity);
    }
    offer.verify_output(totals)?;
    // The wire contract does not require parent-first manifest order.
    entries.sort_by_key(|entry| match entry {
        Entry::Directory { path } | Entry::File { path, .. } => path.matches('/').count(),
    });
    Ok(entries)
}

// Publish progress only after the file accepted the bytes, including
// partial writes within a large member.
struct Output<'a>(&'a mut File, &'a AtomicU64);
impl Write for Output<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.0.write(buf)?;
        self.1.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

/// Names, sizes and hashes of everything in a payload, in one order. Unlike the archive's own hash
/// it stays the same whichever version of Momo packs the same files again.
pub(super) fn contents(entries: &[Entry]) -> Result<String, Refusal> {
    let mut entries: Vec<&Entry> = entries.iter().collect();
    entries.sort_by_key(|entry| match entry {
        Entry::Directory { path } | Entry::File { path, .. } => path,
    });
    let list = serde_json::to_vec(&entries).map_err(|_| Refusal::InvalidManifest)?;
    Ok(crate::sha256_hex(&list))
}

/// The finished payload in `root` as an archive again, only if it still holds exactly `expected`.
/// Everything is hashed as it goes into the archive, so a file changed meanwhile fails too. This
/// chooses nothing: what a person approved for the first send stays in, and nothing joins it.
pub(super) fn repack(root: &Path, offer: &Offer, expected: &str) -> Result<Packed, Refusal> {
    let changed = |_| Refusal::SourceChanged;
    let mut found = Vec::new();
    let mut totals = Totals::default();
    let mut pending = Vec::new();
    let (parent, name) = (
        Dir::open(root.parent().ok_or(Refusal::UnsafePath)?)?,
        root.file_name()
            .and_then(|name| name.to_str())
            .ok_or(Refusal::UnsafePath)?,
    );
    parent.children(name, &parent.child(name)?, |child| {
        pending.push(child);
        Ok(())
    })?;
    while let Some(path) = pending.pop() {
        let (parent, name) = Dir::open(root)?.parent(&path).map_err(changed)?;
        let file = parent.child(name).map_err(changed)?;
        let before = stamp(&file).map_err(changed)?;
        totals.entries += 1;
        totals.bytes = totals.bytes.saturating_add(before.bytes);
        if totals.entries > offer.totals.entries || totals.bytes > offer.totals.bytes {
            return Err(Refusal::SourceChanged);
        }
        if before.directory {
            parent.children(name, &file, |child| {
                pending.push(format!("{path}/{child}"));
                Ok(())
            })?;
        }
        found.push((path, before.directory, before.bytes));
    }
    if totals != offer.totals {
        return Err(Refusal::SourceChanged);
    }
    found.sort();
    let mut zip = Writer::new(totals, found.iter().map(|f| f.0.len() as u64).sum())?;
    let mut entries = Vec::new();
    for (path, directory, bytes) in found {
        entries.push(if directory {
            zip.directory(&path)?;
            Entry::Directory { path }
        } else {
            let (parent, name) = Dir::open(root)?.parent(&path).map_err(changed)?;
            let file = parent.child(name).map_err(changed)?;
            stamp(&file).map_err(changed)?;
            let sha256 = zip.file(&path, file, bytes)?;
            Entry::File {
                path,
                bytes,
                sha256,
            }
        });
    }
    if contents(&entries)? != expected {
        return Err(Refusal::SourceChanged);
    }
    // The transfer gets its id from what was packed (`transfer_id`).
    let none = || "unassigned".to_owned();
    zip.finish(entries, totals, offer.omitted, none(), none())
}

/// Only the store supplies the private, unpublished destination. Never pass
/// an archive-provided path to ZIP extraction or restore modes or symlinks.
/// Returns the payload's `contents`.
pub(super) fn extract(
    mut file: File,
    offer: &Offer,
    root: &Path,
    written: &AtomicU64,
) -> Result<String, Refusal> {
    offer.required_bytes()?;
    file.rewind()?;
    let digest = copy_exact(
        &mut file,
        io::sink(),
        offer.archive_bytes,
        Refusal::Integrity,
    )?;
    offer.verify_archive(file.metadata()?.len(), &digest)?;
    let count = offer.totals.entries + 1;
    index(&mut file, count)?;
    let mut zip = ZipArchive::new(BufReader::new(file))?;
    if zip.len() as u64 != count || zip.has_overlapping_entries()? {
        return Err(Refusal::InvalidManifest);
    }
    let entries = manifest(&mut zip, offer)?;
    let contents = contents(&entries)?;
    let mut dirs = HashSet::new();
    let mut actual = Totals::default();
    for entry in entries {
        let (path, bytes, hash) = match &entry {
            Entry::Directory { path } => (path, 0, None),
            Entry::File {
                path,
                bytes,
                sha256,
            } => (path, *bytes, Some(sha256)),
        };
        if path
            .rsplit_once('/')
            .is_some_and(|(parent, _)| !dirs.contains(parent))
        {
            return Err(Refusal::UnsafePath);
        }
        let directory = hash.is_none();
        let key = format!("payload/{path}{}", if directory { "/" } else { "" });
        let member = zip.by_name(&key)?;
        if member.is_symlink()
            || member.encrypted()
            || member.is_dir() != directory
            || member.size() != bytes
            || member.name_raw() != key.as_bytes()
        {
            return Err(Refusal::InvalidManifest);
        }
        let (parent, name) = Dir::open(root)?.parent(path)?;
        let output = parent.create(name, directory)?;
        if let (Some(mut out), Some(expected)) = (output, hash) {
            if copy_exact(member, Output(&mut out, written), bytes, Refusal::Integrity)?
                != *expected
            {
                return Err(Refusal::Integrity);
            }
            actual.bytes += out.metadata()?.len();
        } else {
            copy_exact(member, io::sink(), 0, Refusal::Integrity)?;
            dirs.insert(path.clone());
        }
        actual.entries += 1;
    }
    offer.verify_output(actual)?;
    Ok(contents)
}

#[test]
fn temporary_archives_reserve_before_writing_and_release_on_drop() {
    let held = Mutex::new(0);
    // Two 60-byte inputs with one 4-byte name each would fit by
    // themselves. Only one archive fits after allowing for ZIP overhead.
    let totals = Totals {
        entries: 1,
        bytes: 60,
    };
    let required = 60 + 1 + 16 + 2 * 1024;
    let room = || Some(((512 << 20) + required + 40, 1 << 30));
    assert!(matches!(
        Reservation::take(&held,totals,4,||None),
        Err(Refusal::TemporarySpaceUnknown{required:n}) if n==required
    ));
    let first = Reservation::take(&held, totals, 4, room).unwrap();
    assert!(matches!(
        Reservation::take(&held,totals,4,room),
        Err(Refusal::InsufficientSpace{required:n,available:40}) if n==required
    ));
    drop(first);
    assert!(Reservation::take(&held, totals, 4, room).is_ok());
}
