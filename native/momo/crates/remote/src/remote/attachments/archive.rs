use super::{
    Entry, Offer, Omissions, Refusal, Totals,
    files::Dir,
    selection::{PATH_BUDGET, portable},
};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs::File,
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::Path,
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

pub(super) struct Writer(ZipWriter<File>);

fn options() -> SimpleFileOptions {
    SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .large_file(true)
}

impl Writer {
    pub fn new() -> Result<Self, Refusal> {
        Ok(Self(ZipWriter::new(tempfile::tempfile()?)))
    }
    pub fn directory(&mut self, path: &str) -> Result<(), Refusal> {
        self.0
            .add_directory(format!("payload/{path}/"), SimpleFileOptions::default())?;
        Ok(())
    }
    pub fn file(&mut self, path: &str, file: File, bytes: u64) -> Result<String, Refusal> {
        self.0.start_file(format!("payload/{path}"), options())?;
        copy_exact(file, &mut self.0, bytes, Refusal::SourceChanged)
    }
    pub fn finish(
        mut self,
        entries: Vec<Entry>,
        totals: Totals,
        omitted: Omissions,
        id: String,
        destination: String,
    ) -> Result<Packed, Refusal> {
        self.0.start_file(MANIFEST, options())?;
        for entry in entries {
            serde_json::to_writer(&mut self.0, &entry).map_err(|_| Refusal::Io)?;
            self.0.write_all(b"\n")?;
        }
        let mut file = self.0.finish()?;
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

/// Only the store supplies the private, unpublished destination. Never pass
/// an archive-provided path to ZIP extraction or restore modes or symlinks.
pub(super) fn extract(mut file: File, offer: &Offer, root: &Path) -> Result<(), Refusal> {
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
            if copy_exact(member, &mut out, bytes, Refusal::Integrity)? != *expected {
                return Err(Refusal::Integrity);
            }
            actual.bytes += out.metadata()?.len();
        } else {
            copy_exact(member, io::sink(), 0, Refusal::Integrity)?;
            dirs.insert(path.clone());
        }
        actual.entries += 1;
    }
    offer.verify_output(actual)
}
