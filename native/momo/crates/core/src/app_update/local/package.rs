//! Copy from a checked handle, into the one private name that startup also sweeps after an interrupted inspection.
use super::pe;
use crate::fs::disk::linked;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek};
use std::path::Path;

const MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const SETUP_HEAD: u64 = 4 * 1024 * 1024;

fn open_picked(path: &Path) -> io::Result<(File, u64)> {
    let invalid = || io::Error::other("the picked file is not a plain file Momo can read");
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    let before = {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        fs::symlink_metadata(path).map_err(|_| invalid())?
    };
    #[cfg(windows)]
    let entry = {
        use std::os::windows::fs::OpenOptionsExt;
        // Keep the lstat handle for its file index, which std::fs::Metadata omits.
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
        options
            .clone()
            .access_mode(0)
            .open(path)
            .map_err(|_| invalid())?
    };
    #[cfg(windows)]
    let before = entry.metadata()?;
    if !before.is_file() || linked(&before) || !(1..=MAX_BYTES).contains(&before.len()) {
        return Err(invalid());
    }
    let source = options.open(path)?;
    let opened = source.metadata()?;
    #[cfg(unix)]
    let same = {
        use std::os::unix::fs::MetadataExt;
        before.dev() == opened.dev() && before.ino() == opened.ino()
    };
    #[cfg(windows)]
    let same = {
        let (vol, id, _) = crate::sys::file_identity(&entry)?;
        let (opened_vol, opened_id, _) = crate::sys::file_identity(&source)?;
        (vol, id) == (opened_vol, opened_id)
    };
    if !same || !opened.is_file() || linked(&opened) || opened.len() != before.len() {
        return Err(io::Error::other(
            "the picked file changed while it was opened",
        ));
    }
    Ok((source, opened.len()))
}

pub(super) fn replace_pick(
    picked: &Path,
    dest: &Path,
    windows: bool,
) -> io::Result<Option<pe::Facts>> {
    let dir = dest
        .parent()
        .ok_or_else(|| io::Error::other("missing updates folder"))?;
    fs::create_dir_all(dir)?;
    let meta = fs::symlink_metadata(dir)?;
    if !meta.is_dir() || linked(&meta) {
        return Err(io::Error::other("unsafe updates folder"));
    }
    match fs::remove_file(dest) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    copy(picked, dest, windows)
}

fn copy(picked: &Path, dest: &Path, windows: bool) -> io::Result<Option<pe::Facts>> {
    let (source, size) = open_picked(picked)?;
    let mut options = OpenOptions::new();
    options.read(windows).write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut target = options.open(dest)?;
    let result = (|| {
        if io::copy(&mut source.take(size + 1), &mut target)? != size {
            return Err(io::Error::other(
                "the picked file changed size during the copy",
            ));
        }
        if !windows {
            return Ok(None);
        }
        target.rewind()?;
        let mut head = Vec::new();
        target.take(SETUP_HEAD).read_to_end(&mut head)?;
        Ok(Some(pe::facts(&head)))
    })();
    // The closure owns the destination handle, so it is closed before removal on Windows.
    if result.is_err() {
        let _ = fs::remove_file(dest);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_once_without_overwriting_or_following_links() {
        let dir = tempfile::tempdir().unwrap();
        let pick = dir.path().join("picked");
        let dest = dir.path().join("updates").join("copy");
        fs::create_dir(dest.parent().unwrap()).unwrap();
        fs::write(&pick, vec![7; 300_000]).unwrap();
        copy(&pick, &dest, false).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), fs::read(&pick).unwrap());
        #[cfg(unix)]
        assert_eq!(
            std::os::unix::fs::PermissionsExt::mode(&fs::metadata(&dest).unwrap().permissions())
                & 0o777,
            0o600
        );
        fs::write(&pick, "new").unwrap();
        assert!(copy(&pick, &dest, false).is_err());
        assert_eq!(fs::metadata(&dest).unwrap().len(), 300_000);
        fs::remove_file(&dest).unwrap();
        let link = dir.path().join("link");
        if crate::fs::disk::test_symlink(&pick, &link) {
            assert!(copy(&link, &dest, false).is_err());
        }
        assert!(copy(dir.path(), &dest, false).is_err());
        fs::remove_file(&pick).unwrap();
        assert!(copy(&pick, &dest, false).is_err());
        let empty = File::create(&pick).unwrap();
        assert!(copy(&pick, &dest, false).is_err());
        #[cfg(unix)] // Sparse on the test filesystem; never write a multi-gigabyte fixture.
        {
            empty.set_len(MAX_BYTES + 1).unwrap();
            assert!(copy(&pick, &dest, false).is_err());
        }
        drop(empty);
        assert!(!dest.exists());
    }
}
