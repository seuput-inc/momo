//! All child operations take a single checked component. Keep the parent open
//! across the operation. On Windows, share writes only after pinning a child:
//! NTFS requires an empty directory to install a reparse point.
use super::Refusal;
use std::fs::File;
use std::path::{Component, Path};
use std::time::SystemTime;

#[cfg(windows)]
const READ_WRITE: u32 = 1 | 2; // FILE_SHARE_READ | FILE_SHARE_WRITE, no FILE_SHARE_DELETE

#[derive(PartialEq, Eq)]
pub(super) struct Stamp {
    pub directory: bool,
    pub bytes: u64,
    modified: SystemTime,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
    #[cfg(windows)]
    identity: (u32, u64, u32, u64),
}

pub(super) fn stamp(file: &File) -> Result<Stamp, Refusal> {
    let m = file.metadata()?;
    if crate::fs::disk::linked(&m) || !(m.is_dir() || m.is_file()) {
        return Err(Refusal::Link);
    }
    #[cfg(unix)]
    let identity = {
        use std::os::unix::fs::MetadataExt;
        if m.is_file() && m.nlink() != 1 {
            return Err(Refusal::Link);
        }
        (m.dev(), m.ino(), m.ctime(), m.ctime_nsec())
    };
    #[cfg(windows)]
    let identity = {
        let id = crate::sys::file_identity_born(file)?;
        if m.is_file() && id.2 != 1 {
            return Err(Refusal::Link);
        }
        id
    };
    Ok(Stamp {
        directory: m.is_dir(),
        bytes: if m.is_file() { m.len() } else { 0 },
        modified: m.modified()?,
        identity,
    })
}

pub(super) struct Dir {
    file: File,
    #[cfg(windows)]
    path: std::path::PathBuf,
    #[cfg(windows)]
    guards: Vec<File>,
}

impl Dir {
    /// The caller supplies an absolute, authorized workspace or profile root.
    pub fn open(path: &Path) -> Result<Self, Refusal> {
        if !path.is_absolute() || path.components().any(|c| matches!(c, Component::ParentDir)) {
            return Err(Refusal::UnsafePath);
        }
        let root = path.ancestors().last().ok_or(Refusal::UnsafePath)?;
        #[cfg(unix)]
        let mut dir = Self {
            file: File::open(root)?,
        };
        #[cfg(windows)]
        let mut dir = Self {
            file: win_open(root, 1, Refusal::from)?,
            path: root.to_owned(),
            guards: Vec::new(),
        };
        for part in path.components() {
            if let Component::Normal(name) = part {
                dir = dir.descend(name.to_str().ok_or(Refusal::UnsupportedName)?)?;
            }
        }
        Ok(dir)
    }

    /// MoveFileEx opens the target directory for writing. Pin the slot's regular
    /// lock file before relaxing the leaf, denying delete sharing on both handles.
    pub(super) fn for_receipts(self) -> Result<Self, Refusal> {
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let mut dir = self;
            let pin = File::options()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .share_mode(READ_WRITE)
                .custom_flags(0x0020_0000) // FILE_FLAG_OPEN_REPARSE_POINT
                .open(dir.path.join(super::store::LOCK))?;
            if stamp(&pin)?.directory {
                return Err(Refusal::UnsafePath);
            }
            dir.guards.push(pin);
            dir.file = win_open(&dir.path, READ_WRITE, Refusal::from)?;
            Ok(dir)
        }
        #[cfg(unix)]
        Ok(self)
    }

    pub fn parent(mut self, path: &str) -> Result<(Self, &str), Refusal> {
        let mut parts = path.split('/');
        let name = parts.next_back().ok_or(Refusal::UnsafePath)?;
        for part in parts {
            self = self.descend(part)?;
        }
        Ok((self, name))
    }

    fn descend(self, name: &str) -> Result<Self, Refusal> {
        let file = self.child(name)?;
        if !file.metadata()?.is_dir() {
            return Err(Refusal::UnsafePath);
        }
        #[cfg(windows)]
        let guards = {
            let mut guards = self.guards;
            // The open child now keeps its parent nonempty. Allow sibling
            // replacements (e.g. prefs.json) without a gap in rename protection.
            guards.push(win_open(&self.path, READ_WRITE, Refusal::from)?);
            drop(self.file);
            guards
        };
        Ok(Self {
            file,
            #[cfg(windows)]
            path: self.path.join(name),
            #[cfg(windows)]
            guards,
        })
    }

    pub fn child(&self, name: &str) -> Result<File, Refusal> {
        #[cfg(unix)]
        {
            use rustix::fs::{self, AtFlags, FileType, Mode, OFlags};
            let stat = fs::statat(&self.file, name, AtFlags::SYMLINK_NOFOLLOW)
                .map_err(std::io::Error::from)?;
            if !matches!(
                FileType::from_raw_mode(stat.st_mode),
                FileType::Directory | FileType::RegularFile
            ) {
                return Err(Refusal::Link);
            }
            let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
            Ok(fs::openat(&self.file, name, flags, Mode::empty())
                .map_err(std::io::Error::from)?
                .into())
        }
        #[cfg(windows)]
        {
            win_open(&self.path.join(name), 1, Refusal::from)
        }
    }

    /// Only a conflict opening a selected entry can tell the sender to close a file.
    pub fn source_child(&self, name: &str) -> Result<File, Refusal> {
        #[cfg(windows)]
        return win_open(&self.path.join(name), 1, win_source_error);
        #[cfg(unix)]
        self.child(name)
    }

    pub fn children(
        &self,
        name: &str,
        dir: &File,
        mut visit: impl FnMut(String) -> Result<(), Refusal>,
    ) -> Result<(), Refusal> {
        #[cfg(unix)]
        {
            let _ = name;
            for entry in rustix::fs::Dir::read_from(dir).map_err(std::io::Error::from)? {
                let entry = entry.map_err(std::io::Error::from)?;
                let name = entry
                    .file_name()
                    .to_str()
                    .map_err(|_| Refusal::UnsupportedName)?;
                if !matches!(name, "." | "..") {
                    visit(name.to_owned())?;
                }
            }
        }
        #[cfg(windows)]
        {
            let _ = dir;
            for entry in std::fs::read_dir(self.path.join(name))? {
                visit(
                    entry?
                        .file_name()
                        .into_string()
                        .map_err(|_| Refusal::UnsupportedName)?,
                )?;
            }
        }
        Ok(())
    }

    pub fn create(&self, name: &str, directory: bool) -> Result<Option<File>, Refusal> {
        #[cfg(unix)]
        {
            use rustix::fs::{self, Mode, OFlags};
            if directory {
                fs::mkdirat(&self.file, name, Mode::RWXU).map_err(std::io::Error::from)?;
                return Ok(None);
            }
            let flags =
                OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            Ok(Some(
                fs::openat(&self.file, name, flags, Mode::RUSR | Mode::WUSR)
                    .map_err(std::io::Error::from)?
                    .into(),
            ))
        }
        #[cfg(windows)]
        {
            let path = self.path.join(name);
            if directory {
                std::fs::create_dir(path)?;
                return Ok(None);
            }
            Ok(Some(File::create_new(path)?))
        }
    }
}

#[cfg(any(windows, test))]
fn win_source_error(error: std::io::Error) -> Refusal {
    match error.raw_os_error() {
        Some(32) => Refusal::FileInUse, // ERROR_SHARING_VIOLATION
        _ => error.into(),
    }
}

#[cfg(windows)]
fn win_open(
    path: &Path,
    sharing: u32,
    on_error: fn(std::io::Error) -> Refusal,
) -> Result<File, Refusal> {
    use std::os::windows::fs::OpenOptionsExt;
    let file = File::options()
        .read(true)
        .share_mode(sharing)
        .custom_flags(0x0200_0000 | 0x0020_0000)
        .open(path)
        .map_err(on_error)?;
    if crate::fs::disk::linked(&file.metadata()?) {
        return Err(Refusal::Link);
    }
    // A short DOS alias must not hide the real name from the secret filter.
    if let Some(name) = path.file_name()
        && !crate::sys::final_file_path(&file)?
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case(name))
    {
        return Err(Refusal::UnsupportedName);
    }
    Ok(file)
}

#[test]
fn only_a_windows_source_sharing_violation_reports_a_busy_file() {
    use std::io::Error;
    let refusal = win_source_error(Error::from_raw_os_error(32));
    assert_eq!(
        serde_json::to_value(refusal).unwrap(),
        serde_json::json!({"reason":"fileInUse"})
    );
    for code in [2, 5, 33] {
        assert_eq!(
            win_source_error(Error::from_raw_os_error(code)),
            Refusal::Io
        );
    }
    assert_eq!(Refusal::from(Error::from_raw_os_error(32)), Refusal::Io);
}
