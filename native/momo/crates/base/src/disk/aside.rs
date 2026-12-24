//! Takes build output out of a checkout by the folders themselves, never by a path read twice. Every folder on the way
//! is opened from the one above it without following a link, and a folder goes only while it is the very one that was
//! judged (its device and inode): whatever replaces a folder of the checkout meanwhile, a link out of it included,
//! nothing else is moved or deleted.
//!
//! `Judged` (what may go) → `SetAside` (moved out of the checkout in one step each) → `settle` (looked at again where
//! nobody reaches it by its name) → `free`. Until `free` it all can go back (`put_back`).

use std::path::{Path, PathBuf};

use super::tree::{live, under};
use crate::git::read::blocking;
use crate::server::{Fault, Scope};

/// A folder of the checkout that the project makes again, as it was judged.
pub(super) struct Candidate {
    /// Relative, `/`-separated, without a slash at its end.
    pub entry: String,
    pub reason: String,
    pub id: at::Id,
}

/// The folders of one checkout that may go.
pub struct Judged {
    pub(super) worktree: PathBuf,
    pub(super) candidates: Vec<Candidate>,
}

impl Judged {
    /// Moves the folders out of the checkout. `go` is asked right before each move and once after the last: at the
    /// first no everything is back in its place and the answer is none. Quick, so a caller whose state decides `go`
    /// can run it where that state cannot change in between.
    pub fn set_aside(self, go: &dyn Fn() -> bool) -> Option<SetAside> {
        let mut aside = SetAside {
            worktree: self.worktree,
            moved: Vec::new(),
        };
        #[cfg(test)]
        super::facts::tests::stage("judged", &aside.worktree);
        let mut free = true;
        for candidate in self.candidates {
            free = go();
            if !free {
                break;
            }
            if let Err(error) = aside.take(candidate) {
                eprintln!("[disk-care] kept {error}");
            }
        }
        if free && go() {
            return Some(aside);
        }
        aside.put_back();
        None
    }
}

struct Moved {
    candidate: Candidate,
    /// Its name now, beside the checkout.
    name: String,
}

/// Folders moved out of their checkout. Nobody reaches them by their old names, so they are deleted without the
/// repository lock and the folder claim, which others wait for. What is not deleted here a later pass finishes.
pub struct SetAside {
    worktree: PathBuf,
    moved: Vec<Moved>,
}

impl SetAside {
    fn beside(&self) -> &Path {
        self.worktree.parent().unwrap_or(&self.worktree)
    }

    fn take(&mut self, candidate: Candidate) -> Result<(), String> {
        let kept = |why: &dyn std::fmt::Display| format!("{}: {why}", candidate.entry);
        let name =
            super::facts::aside_name(&self.worktree).map_err(|fault| kept(&fault.message))?;
        at::rename(
            (&self.worktree, &candidate.entry),
            (self.beside(), &name),
            candidate.id,
        )
        .map_err(|error| kept(&error))?;
        self.moved.push(Moved { candidate, name });
        Ok(())
    }

    /// Every folder back under its name. A build that began meanwhile may have made a new one: that stays, and a later
    /// pass drops the old one unless it holds somebody's data.
    pub fn put_back(self) {
        for moved in &self.moved {
            self.restore(moved);
        }
    }

    fn restore(&self, moved: &Moved) {
        let entry = &moved.candidate.entry;
        let from = (self.beside(), moved.name.as_str());
        if let Err(error) = at::rename(from, (&self.worktree, entry), moved.candidate.id) {
            eprintln!(
                "[disk-care] {} not put back: {error}",
                under(&self.worktree.to_string_lossy(), entry).display()
            );
        }
    }

    /// The last look, now that nobody comes in by the old names: none, with everything back, when a process works in
    /// the checkout or in one of the folders. A folder that got something of a person's meanwhile goes back alone.
    pub async fn settle(mut self, scope: &Scope) -> Result<Option<SetAside>, Fault> {
        let scope = scope.clone();
        blocking(move || {
            #[cfg(test)]
            super::facts::tests::stage("moved", &self.worktree);
            let mut folders = vec![self.worktree.clone()];
            folders.extend(
                self.moved
                    .iter()
                    .map(|moved| self.beside().join(&moved.name)),
            );
            let folders: Vec<&Path> = folders.iter().map(PathBuf::as_path).collect();
            if !self.moved.is_empty() && super::facts::processes_in(&folders) {
                self.put_back();
                return None;
            }
            let mut moved = std::mem::take(&mut self.moved);
            moved.retain(|moved| {
                let folder = (self.beside(), moved.name.as_str());
                let place = Some((self.worktree.as_path(), moved.candidate.entry.as_str()));
                let kept = at::keeps(folder, place, &moved.candidate.reason, &scope);
                if let Some(why) = &kept {
                    eprintln!("[disk-care] kept {}: {why}", moved.candidate.entry);
                    self.restore(moved);
                }
                kept.is_none()
            });
            self.moved = moved;
            Some(self)
        })
        .await
    }

    /// The bytes and folders deleted.
    pub async fn free(self, scope: &Scope) -> Result<(u64, usize), Fault> {
        let scope = scope.clone();
        blocking(move || {
            let mut freed = (0, 0);
            for moved in &self.moved {
                live(&scope)?;
                let path = self.beside().join(&moved.name);
                let bytes = super::sizes::measure(&path, None, 0.0, &scope)?.bytes;
                at::remove((self.beside(), &moved.name), moved.candidate.id, &scope).map_err(
                    |error| match live(&scope) {
                        Ok(()) => super::tree::fault(&error, "rm", &path),
                        Err(cancelled) => cancelled,
                    },
                )?;
                freed.0 += bytes;
                freed.1 += 1;
            }
            Ok(freed)
        })
        .await?
    }
}

/// Whether a name says that a person's data or secrets are in the file: an environment file, a local database (its
/// journals too), and outside installed packages, whose tests ship some, a key. A `.git` is a repository of its own.
#[cfg(unix)]
fn personal(name: &str, reason: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let end = name.rsplit_once('.').map_or("", |(_, end)| end);
    name == ".git"
        || name.starts_with(".env")
        || end == "env"
        || end.starts_with("sqlite")
        || matches!(end, "db" | "db3")
        || end.starts_with("db-")
        || end.starts_with("db3-")
        || reason != "lockfile-dependencies" && matches!(end, "pem" | "key" | "p12" | "pfx")
}

/// Whether a link at `entry` in the checkout, read by its words alone, leads out of the checkout.
#[cfg(unix)]
fn leads_out(worktree: &Path, entry: &Path, to: &Path) -> bool {
    use std::path::Component;
    let inside = to.strip_prefix(worktree);
    let mut depth = match inside {
        Ok(_) => 0,
        Err(_) if to.is_absolute() => return true,
        Err(_) => entry.components().count().saturating_sub(1),
    };
    for part in inside.unwrap_or(to).components() {
        match part {
            Component::Normal(_) => depth += 1,
            Component::CurDir => {}
            Component::ParentDir if depth > 0 => depth -= 1,
            _ => return true,
        }
    }
    false
}

/// The calls, each relative to a folder held open. `(root, relative)`: `root` absolute and real.
#[cfg(unix)]
pub(super) mod at {
    use std::ffi::OsStr;
    use std::io;
    use std::os::fd::OwnedFd;
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Component, Path, PathBuf};

    use rustix::fs::{
        AtFlags, Dir, FileType, Mode, OFlags, RenameFlags, Stat, fstat, open, openat, readlinkat,
        renameat_with, statat, unlinkat,
    };

    use crate::server::Scope;

    #[derive(Clone, Copy, PartialEq, Eq)]
    pub struct Id(u64, u64);

    impl Id {
        #[allow(
            clippy::unnecessary_cast,
            clippy::cast_sign_loss,
            reason = "device numbers are signed on macOS and unsigned on Linux"
        )]
        fn of(stat: &Stat) -> Id {
            Id(stat.st_dev as u64, stat.st_ino as u64)
        }
    }

    const FOLDER: OFlags = OFlags::RDONLY
        .union(OFlags::CLOEXEC)
        .union(OFlags::DIRECTORY)
        .union(OFlags::NOFOLLOW);

    fn other(why: &'static str) -> io::Error {
        io::Error::other(why)
    }

    /// Down from `/`, one name at a time: a link anywhere on the way is an error.
    fn folder(path: &Path) -> io::Result<OwnedFd> {
        let mut dir = open("/", FOLDER, Mode::empty())?;
        for part in path.components() {
            match part {
                Component::RootDir | Component::CurDir => {}
                Component::Normal(name) => dir = openat(&dir, name, FOLDER, Mode::empty())?,
                _ => return Err(other("not a real path")),
            }
        }
        Ok(dir)
    }

    /// The folder that holds `relative` below `root`, and the last name.
    fn holder<'a>((root, relative): (&Path, &'a str)) -> io::Result<(OwnedFd, &'a str)> {
        let (parents, name) = relative.rsplit_once('/').unwrap_or(("", relative));
        if matches!(name, "" | "." | "..") {
            return Err(other("not a name in the checkout"));
        }
        let mut path = PathBuf::from(root);
        path.push(parents);
        Ok((folder(&path)?, name))
    }

    /// The folder `name` of `dir`: a link or a file is an error.
    fn id_in(dir: &OwnedFd, name: &str) -> io::Result<Id> {
        let stat = statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::Directory {
            return Err(other("no longer a folder"));
        }
        Ok(Id::of(&stat))
    }

    pub fn id(at: (&Path, &str)) -> io::Result<Id> {
        let (dir, name) = holder(at)?;
        id_in(&dir, name)
    }

    /// Moves the folder `id` from one name to an unused other one. Whatever else had its name goes straight back.
    pub fn rename(from: (&Path, &str), to: (&Path, &str), id: Id) -> io::Result<()> {
        #[cfg(test)]
        let root = from.0;
        let (from, name) = holder(from)?;
        let (to, new) = holder(to)?;
        if id_in(&from, name)? != id {
            return Err(other("replaced since it was judged"));
        }
        #[cfg(test)]
        super::super::facts::tests::stage("moving", root);
        renameat_with(&from, name, &to, new, RenameFlags::NOREPLACE)?;
        if id_in(&to, new).is_ok_and(|moved| moved == id) {
            return Ok(());
        }
        renameat_with(&to, new, &from, name, RenameFlags::NOREPLACE)?;
        Err(other("replaced since it was judged"))
    }

    struct Entry {
        name: Vec<u8>,
        kind: FileType,
    }

    impl Entry {
        fn os(&self) -> &OsStr {
            OsStr::from_bytes(&self.name)
        }
    }

    fn entries(dir: &OwnedFd) -> io::Result<Vec<Entry>> {
        let mut found = Vec::new();
        for entry in Dir::read_from(dir)? {
            let entry = entry?;
            let name = entry.file_name().to_bytes().to_vec();
            if name == b"." || name == b".." {
                continue;
            }
            let kind = match entry.file_type() {
                FileType::Unknown => {
                    let stat = statat(dir, entry.file_name(), AtFlags::SYMLINK_NOFOLLOW)?;
                    FileType::from_raw_mode(stat.st_mode)
                }
                kind => kind,
            };
            found.push(Entry { name, kind });
        }
        Ok(found)
    }

    /// Why the folder has to stay whole, or none: something in it is a person's by its name (`personal`), a link leads
    /// out of the checkout, there is a socket or device, or a part of it cannot be read. A link that stays in the
    /// checkout holds nothing: package managers and builds are made of them, and deleting one follows none. `place`:
    /// the checkout and the folder's name in it, where its links are read from (none: unknown, links are not read).
    pub fn keeps(
        at: (&Path, &str),
        place: Option<(&Path, &str)>,
        reason: &str,
        scope: &Scope,
    ) -> Option<String> {
        let look = || {
            let (dir, name) = holder(at)?;
            let dir = openat(&dir, name, FOLDER, Mode::empty())?;
            let (worktree, entry) = place.map_or((None, name), |(root, entry)| (Some(root), entry));
            look_in(&dir, worktree, Path::new(entry), reason, scope)
        };
        look().unwrap_or_else(|error: io::Error| Some(error.to_string()))
    }

    fn look_in(
        dir: &OwnedFd,
        worktree: Option<&Path>,
        path: &Path,
        reason: &str,
        scope: &Scope,
    ) -> io::Result<Option<String>> {
        if scope.cancelled() {
            return Err(other("cancelled"));
        }
        for entry in entries(dir)? {
            let at = path.join(entry.os());
            let holds = |what: &str| Ok(Some(format!("{} is {what}", at.display())));
            if super::personal(&entry.os().to_string_lossy(), reason) {
                return holds("somebody's data");
            }
            match entry.kind {
                FileType::RegularFile => {}
                FileType::Directory => {
                    let inner = openat(dir, entry.os(), FOLDER, Mode::empty())?;
                    if let Some(why) = look_in(&inner, worktree, &at, reason, scope)? {
                        return Ok(Some(why));
                    }
                }
                FileType::Symlink => {
                    let Some(worktree) = worktree else { continue };
                    let to = readlinkat(dir, entry.os(), Vec::new())?;
                    if super::leads_out(worktree, &at, Path::new(OsStr::from_bytes(to.to_bytes())))
                    {
                        return holds("a link out of the checkout");
                    }
                }
                _ => return holds("neither a file nor a folder"),
            }
        }
        Ok(None)
    }

    /// Deletes the folder `id` and what is in it, following no link.
    pub fn remove(at: (&Path, &str), id: Id, scope: &Scope) -> io::Result<()> {
        let (holder, name) = holder(at)?;
        let dir = match openat(&holder, name, FOLDER, Mode::empty()) {
            // Another pass finished it.
            Err(rustix::io::Errno::NOENT) => return Ok(()),
            dir => dir?,
        };
        if Id::of(&fstat(&dir)?) != id {
            return Err(other("replaced since it was moved out"));
        }
        empty(&dir, scope)?;
        gone(unlinkat(&holder, name, AtFlags::REMOVEDIR))
    }

    fn gone(done: rustix::io::Result<()>) -> io::Result<()> {
        match done {
            Err(rustix::io::Errno::NOENT) => Ok(()),
            done => Ok(done?),
        }
    }

    fn empty(dir: &OwnedFd, scope: &Scope) -> io::Result<()> {
        if scope.cancelled() {
            return Err(other("cancelled"));
        }
        for entry in entries(dir)? {
            let mut flags = AtFlags::empty();
            if entry.kind == FileType::Directory {
                match openat(dir, entry.os(), FOLDER, Mode::empty()) {
                    Err(rustix::io::Errno::NOENT) => continue,
                    inner => empty(&inner?, scope)?,
                }
                flags = AtFlags::REMOVEDIR;
            }
            gone(unlinkat(dir, entry.os(), flags))?;
        }
        Ok(())
    }
}

/// Windows cannot tell which folders processes work in, so nothing is judged free there (`facts::judge_artifacts`).
#[cfg(not(unix))]
pub(super) mod at {
    use std::io;
    use std::path::Path;

    use crate::server::Scope;

    #[derive(Clone, Copy)]
    pub struct Id;

    pub fn id(_at: (&Path, &str)) -> io::Result<Id> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub fn rename(_from: (&Path, &str), _to: (&Path, &str), _id: Id) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub fn keeps(
        _at: (&Path, &str),
        _place: Option<(&Path, &str)>,
        _reason: &str,
        _scope: &Scope,
    ) -> Option<String> {
        Some("not read on Windows".to_owned())
    }

    pub fn remove(_at: (&Path, &str), _id: Id, _scope: &Scope) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
}
