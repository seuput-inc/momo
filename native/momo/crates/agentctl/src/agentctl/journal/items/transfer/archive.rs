//! Stage into the private operation directory chosen by the owner service.
//! The directory belongs to one transfer only. No peer-controlled component
//! is interpreted as a filename. The writer is serialized by the Items lock.
use std::path::Path;

use super::{Binding, BotRecord, Deserialize, Items, Serialize, Snapshot, invalid, io};

#[derive(PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Archive {
    pub(super) binding: Binding,
    records: Snapshot,
    rolled_back: bool,
}

fn file(directory: &Path) -> io::Result<std::path::PathBuf> {
    let meta = directory.symlink_metadata()?;
    if !meta.is_dir() || crate::fs::disk::linked(&meta) {
        return Err(invalid());
    }
    Ok(directory.join("board-history.json"))
}

fn load(path: &Path) -> io::Result<Option<Archive>> {
    match path.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Ok(meta) if meta.is_file() && !crate::fs::disk::linked(&meta) => {}
        _ => return Err(invalid()),
    }
    let file = crate::sessions::open_checked(&path.canonicalize()?).ok_or_else(invalid)?;
    Ok(Some(serde_json::from_reader(std::io::BufReader::new(
        file,
    ))?))
}

impl Archive {
    fn save(&self, path: &Path) -> io::Result<()> {
        // No delayed write may resurrect a rejected or rolled-back transfer.
        crate::disk::tree::write_durable(path, |writer| {
            serde_json::to_writer(writer, self).map_err(io::Error::from)
        })
        .map_err(|_| io::Error::other("Could not commit bot history"))
    }

    /// An identical retry reads the original archive. A changed mapping, stale
    /// source, conflicting file or previous rollback cannot be overwritten.
    pub fn stage(
        directory: &Path,
        destination: &mut Items,
        bots: &[BotRecord],
        expected: &Binding,
        records: Snapshot,
    ) -> io::Result<Self> {
        let binding = Binding::checked(
            &expected.operation,
            destination,
            bots,
            &records,
            &expected.bots,
        )?;
        if binding != *expected {
            return Err(invalid());
        }
        let path = file(directory)?;
        let archive = Self {
            binding,
            records,
            rolled_back: false,
        };
        match load(&path)? {
            None => archive.save(&path)?,
            Some(old) if old == archive => {
                // A prior rename can have succeeded before the directory flush failed.
                #[cfg(unix)]
                crate::disk::tree::sync_dir(directory)?;
                return Ok(old);
            }
            Some(_) => return Err(invalid()),
        }
        Ok(archive)
    }

    /// The binding comes from the owner's separately confirmed operation.
    /// Recovery never activates the archived state, even on repeated calls.
    pub fn recover(directory: &Path, destination: &Items, expected: &Binding) -> io::Result<Self> {
        let archive = load(&file(directory)?)?.ok_or_else(invalid)?;
        if archive.binding != *expected
            || destination.question_owner()? != expected.destination
            || archive.records.owner != expected.source
            || !archive.records.boards.keys().eq(expected.bots.keys())
            || crate::sha256_hex(&serde_json::to_vec(&archive.records)?) != expected.digest
        {
            return Err(invalid());
        }
        archive.records.validate()?;
        Ok(archive)
    }

    /// Revoke only this attachment. Keep the original bytes and binding so a
    /// late stage request cannot make a canceled operation visible again.
    pub fn rollback(
        directory: &Path,
        destination: &mut Items,
        expected: &Binding,
    ) -> io::Result<()> {
        let mut archive = Self::recover(directory, destination, expected)?;
        if !archive.rolled_back {
            archive.rolled_back = true;
            archive.save(&file(directory)?)?;
        } else {
            #[cfg(unix)]
            crate::disk::tree::sync_dir(directory)?;
        }
        Ok(())
    }

    pub(super) fn records(&self) -> Option<&Snapshot> {
        (!self.rolled_back).then_some(&self.records)
    }
}
