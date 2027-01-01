//! `at` on Windows, for the Cargo `target/` of a merged worker alone (#1342; `facts::judge` lets nothing else through).
//! Windows has no calls relative to a folder's descriptor, so every folder on the way stays open while its entries are
//! read or moved: an open folder that shares no deletion can be neither renamed nor replaced by a junction.
//!
//! - **A link of any kind keeps the whole build**, a junction or a cloud placeholder too: Cargo makes none.
//! - **In use**: a working folder's handle refuses a second one that may delete, and Windows refuses to move a folder
//!   with anything open below it. A running program closed its file already, so each file is also opened alone and to
//!   write (`in_use`), which an image refuses.
//! - **Our own Cargo locks** are open files in the build: `SetAside::take` lets go of them right before the move.
//!
//! Only `hold` and `alone` differ by system. Tests on other systems run the rest of this file as it is.

use std::fs::File;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::disk::saved::entry::{Entry, Kind, RootId, identity};
use crate::git::build_cache::{Held, profile_lock};
use crate::server::Scope;

/// The volume and index of a folder, and when it was made: Windows gives a freed index to the next folder.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Id(RootId, u128);

impl Id {
    fn of(folder: &File) -> io::Result<Id> {
        let born = folder.metadata()?.created()?;
        let born = born.duration_since(SystemTime::UNIX_EPOCH);
        let born = born.map_err(io::Error::other)?.as_nanos();
        Ok(Id(identity(folder)?, born))
    }

    pub fn text(self) -> String {
        let [a, b, c, d] = self.0;
        format!("{a:x}.{b:x}.{c:x}.{d:x}.{:x}", self.1)
    }
}

fn other(why: &'static str) -> io::Error {
    io::Error::other(why)
}

/// The folder at `path`, never a link, held against being renamed or replaced. Others may still write in it.
fn hold(path: &Path) -> io::Result<File> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let folder = File::options()
            .access_mode(0x81) // FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES: the first makes the sharing count
            .share_mode(3) // FILE_SHARE_READ | FILE_SHARE_WRITE: a move writes to both parents
            .custom_flags(0x0220_0000) // FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT
            .open(path)?;
        let meta = folder.metadata()?;
        if !meta.is_dir() || crate::fs::disk::linked(&meta) {
            return Err(other("not a real folder"));
        }
        Ok(folder)
    }
    #[cfg(not(windows))]
    crate::disk::saved::entry::directory(path)
}

/// The file at `path` for us alone, to read and write: refused while anybody has it open or runs it.
fn alone(path: &Path) -> io::Result<File> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        File::options()
            .access_mode(0xC000_0000) // GENERIC_READ | GENERIC_WRITE
            .share_mode(0)
            .custom_flags(0x0020_0000) // FILE_FLAG_OPEN_REPARSE_POINT
            .open(path)
    }
    // A lock stands in for an open file.
    #[cfg(not(windows))]
    {
        let file = File::open(path)?;
        file.try_lock()?;
        Ok(file)
    }
}

/// A virus scanner or the search index opens a new name for a moment. Under a second in all.
fn patient<T>(mut run: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    const SHARING_VIOLATION: i32 = 32;
    for wait in crate::disk::tree::SYNC_RETRY_MS {
        match run() {
            Err(error)
                if error.kind() == io::ErrorKind::PermissionDenied
                    || (cfg!(windows) && error.raw_os_error() == Some(SHARING_VIOLATION)) =>
            {
                std::thread::sleep(Duration::from_millis(wait));
            }
            done => return done,
        }
    }
    run()
}

/// A folder with every folder above it up to the root it was reached from, all held.
struct Folder {
    path: PathBuf,
    held: Vec<File>,
}

impl Folder {
    fn open(root: &Path, relative: &Path) -> io::Result<Folder> {
        let root_held = hold(root)?;
        // The folder's own name, by which Windows reads no device, stream or trailing dot out of a component.
        #[cfg(windows)]
        let mut path = crate::sys::final_file_path(&root_held)?;
        #[cfg(not(windows))]
        let mut path = root.to_owned();
        let mut held = vec![root_held];
        for part in relative.components() {
            path.push(plain(part)?);
            held.push(hold(&path)?);
        }
        Ok(Folder { path, held })
    }

    fn own(&self) -> io::Result<&File> {
        self.held.last().ok_or_else(|| other("no folder"))
    }

    fn id(&self) -> io::Result<Id> {
        Id::of(self.own()?)
    }

    fn entry<'a>(&self, name: &'a Path) -> io::Result<Entry<'a>> {
        Entry::in_dir(self.own()?.try_clone()?, name, false)
    }
}

fn plain(part: Component<'_>) -> io::Result<&str> {
    let Component::Normal(name) = part else {
        return Err(other("not a name in the checkout"));
    };
    let name = name.to_str().ok_or_else(|| other("not a UTF-8 name"))?;
    if name.ends_with(['.', ' ']) || name.contains([':', '\\']) {
        return Err(other("not a plain name"));
    }
    Ok(name)
}

/// The folder that holds `relative` below `root`, and the last name.
fn holder<'a>((root, relative): (&Path, &'a str)) -> io::Result<(Folder, &'a str)> {
    let relative = Path::new(relative);
    let name = relative.components().next_back();
    let name = plain(name.ok_or_else(|| other("no name"))?)?;
    let parent = relative.parent().unwrap_or(Path::new(""));
    Ok((Folder::open(root, parent)?, name))
}

pub fn id(at: (&Path, &str)) -> io::Result<Id> {
    Folder::open(at.0, Path::new(at.1))?.id()
}

/// Moves the folder `id` from one name to an unused other one. Whatever else had its name goes straight back.
pub fn rename(source: (&Path, &str), destination: (&Path, &str), expected: Id) -> io::Result<()> {
    let (from, name) = holder(source)?;
    let (to, new) = holder(destination)?;
    if id(source)? != expected {
        return Err(other("replaced since it was judged"));
    }
    #[cfg(test)]
    crate::disk::facts::tests::stage("moving", source.0);
    let (old, new) = (from.path.join(name), to.path.join(new));
    let parent = from.id()?;
    crate::sys::move_launcher_exclusive(&old, &new)?;
    if id(destination).is_ok_and(|moved| moved == expected)
        && holder(source).is_ok_and(|(now, _)| now.id().is_ok_and(|now| now == parent))
    {
        return Ok(());
    }
    #[cfg(test)]
    crate::disk::facts::tests::stage("returning", source.0);
    // When its name is taken by now it keeps the new one, which marks nothing for deletion (`HELD`).
    patient(|| crate::sys::move_launcher_exclusive(&new, &old))?;
    Err(other("replaced since it was judged"))
}

/// `rename` back to the checkout. A short hold on a file in it must not strand the build under its other name.
pub fn put_back(source: (&Path, &str), destination: (&Path, &str), id: Id) -> io::Result<()> {
    patient(|| rename(source, destination, id))
}

/// As `at::keeps` elsewhere, for a Cargo build: why the folder has to stay whole, or none.
pub fn keeps(
    at: (&Path, &str),
    place: Option<&super::Place>,
    _installed: Option<SystemTime>,
    locks: Option<&mut Vec<Held>>,
    scope: &Scope,
) -> io::Result<Option<String>> {
    let folder = Folder::open(at.0, Path::new(at.1))?;
    if let Some(place) = place
        && !cargo_build(&folder, place)
    {
        return Ok(Some("unverified Cargo build".to_owned()));
    }
    let mut look = Look {
        cutoff: place.map(|place| place.cutoff),
        locks,
        scope,
        kept: None,
    };
    look.idle(folder.own()?.metadata()?.modified()?)?;
    look.inside(&folder.path, Path::new(""), None)?;
    Ok(look.kept)
}

fn cargo_build(folder: &Folder, place: &super::Place) -> bool {
    let tagged = || -> io::Result<bool> {
        use io::Read;
        let mut tag = Vec::new();
        let file = folder.entry(Path::new("CACHEDIR.TAG"))?.file(false)?;
        file.take(4096).read_to_end(&mut tag)?;
        let parent = Path::new(place.entry).parent().unwrap_or(Path::new(""));
        let manifest = parent.join("Cargo.toml");
        let manifest = Entry::at(place.worktree, &manifest, false)?.kind()?;
        Ok(tag.starts_with(super::CARGO_TAG) && manifest == Kind::File)
    };
    place.proof == super::Proof::Cargo
        && Path::new(place.entry).ends_with("target")
        && tagged().unwrap_or(false)
}

/// When the build script of the unit at `path` ended, as `script_run` elsewhere.
fn script_run(dir: &Path, path: &Path) -> Option<SystemTime> {
    use io::Read;
    if !super::script_unit(path) {
        return None;
    }
    let marker = Path::new("fingerprint").join(super::SCRIPT_RUN);
    let mut file = Entry::at(dir, &marker, false).ok()?.file(false).ok()?;
    let meta = file.metadata().ok()?;
    let mut digest = [0; 16];
    if meta.len() != 16 || file.read_exact(&mut digest).is_err() {
        return None;
    }
    let digest = std::str::from_utf8(&digest).ok()?;
    crate::disk::temp_sweep::hex(digest, 16)
        .then(|| meta.modified().ok())
        .flatten()
}

struct Look<'a> {
    cutoff: Option<u64>,
    locks: Option<&'a mut Vec<Held>>,
    scope: &'a Scope,
    kept: Option<String>,
}

impl Look<'_> {
    fn idle(&self, written: SystemTime) -> io::Result<()> {
        let age = written.duration_since(SystemTime::UNIX_EPOCH).ok();
        if self
            .cutoff
            .is_some_and(|cutoff| age.is_none_or(|age| age >= Duration::from_millis(cutoff)))
        {
            return Err(other("recent build activity"));
        }
        Ok(())
    }

    /// Goes on after the first reason to keep: a fresh file in a kept folder protects its siblings too.
    fn inside(&mut self, dir: &Path, path: &Path, script: Option<SystemTime>) -> io::Result<()> {
        if self.scope.cancelled() {
            return Err(other("cancelled"));
        }
        let _held = hold(dir)?;
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let os = entry.file_name();
            let (at, full) = (path.join(&os), dir.join(&os));
            // The listing's own times can be old for a file with a second name, and Cargo links its outputs.
            let meta = std::fs::symlink_metadata(&full)?;
            let written = meta.modified()?;
            self.idle(written)?;
            let mut keep = |what: &str| {
                self.kept
                    .get_or_insert_with(|| format!("{} is {what}", at.display()));
            };
            let Some(name) = os.to_str() else {
                keep("not a readable name");
                continue;
            };
            if crate::fs::disk::linked(&meta) || !(meta.is_dir() || meta.is_file()) {
                keep("a link or no plain file");
                continue;
            }
            if super::personal(name) || super::key(name) {
                keep("somebody's data");
            }
            if meta.is_dir() {
                let run = script.or_else(|| (name == "out").then(|| script_run(dir, path))?);
                self.inside(&full, &at, run)?;
                continue;
            }
            let generated = name.ends_with(".rs") && script.is_some_and(|end| written <= end);
            if !generated && super::cargo_input(&at, name) {
                keep("an unverified source or local file");
            }
            if let Some(locks) = self.locks.as_mut()
                && profile_lock(name)
            {
                let lock = Entry::at(dir, Path::new(name), false)?.file(false)?;
                locks.push(Held::exclusive(lock)?);
            }
        }
        Ok(())
    }
}

/// Whether somebody works in the folder or has a file of it open. `locked`: this pass holds its Cargo locks, so those
/// files are open and no build runs.
pub fn in_use(at: (&Path, &str), locked: bool, scope: &Scope) -> io::Result<bool> {
    fn used(parent: &File, name: &Path, dir: &Path, locked: bool, scope: &Scope) -> io::Result<()> {
        if scope.cancelled() {
            return Err(other("cancelled"));
        }
        let entry = Entry::in_dir(parent.try_clone()?, name, false)?;
        let held = patient(|| entry.open_directory())?;
        for child in std::fs::read_dir(dir)? {
            let os = child?.file_name();
            let full = dir.join(&os);
            let meta = std::fs::symlink_metadata(&full)?;
            if meta.is_dir() && !crate::fs::disk::linked(&meta) {
                used(&held, Path::new(&os), &full, locked, scope)?;
            } else if !(locked && os.to_str().is_some_and(profile_lock)) {
                patient(|| alone(&full))?;
            }
        }
        Ok(())
    }
    let (parent, name) = holder(at)?;
    let dir = parent.path.join(name);
    Ok(used(parent.own()?, Path::new(name), &dir, locked, scope).is_err())
}

/// Deletes the folder `id` and what is in it by their open handles, following no link: one that is there stays, with
/// the folders that hold it.
pub fn remove(at: (&Path, &str), id: Id, scope: &Scope) -> io::Result<()> {
    fn empty(entry: &Entry<'_>, held: File, dir: &Path, scope: &Scope) -> io::Result<()> {
        if scope.cancelled() {
            return Err(other("cancelled"));
        }
        for child in std::fs::read_dir(dir)? {
            let os = child?.file_name();
            let child = Entry::in_dir(held.try_clone()?, Path::new(&os), false)?;
            match child.kind()? {
                Kind::Directory => {
                    let inner = patient(|| child.open_directory())?;
                    empty(&child, inner, &dir.join(&os), scope)?;
                }
                Kind::File => child.remove_held(patient(|| child.file_to_remove())?)?,
                Kind::Link | Kind::Other => return Err(other("a link came into the build")),
            }
        }
        drop(held);
        patient(|| entry.remove_empty_directory())
    }
    let (parent, name) = holder(at)?;
    let entry = parent.entry(Path::new(name))?;
    let held = match patient(|| entry.open_directory()) {
        // Another pass finished it.
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        held => held?,
    };
    if Id::of(&held)? != id {
        return Err(other("replaced since it was moved out"));
    }
    empty(&entry, held, &parent.path.join(name), scope)
}
