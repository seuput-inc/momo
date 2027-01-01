//! A private temporary root per worker conversation. Only the host creates a Scratch.
//! Never recover deletion authority from a journal, tool arguments or environment.
use momo_base::disk::temp_cleanup::worker::{self, RANDOM, ROOT, owner, private_root};
use momo_base::fs::disk::{linked, spelled};
use momo_base::relock::Relock;
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};

pub const ENV: &str = "MOMO_SCRATCH_DIR";

#[derive(Debug)]
pub struct Scratch {
    work: PathBuf,
    lease: Mutex<Lease>,
}

#[derive(Debug)]
struct Lease {
    marker: PathBuf,
    identity: String,
    lock: Option<ReceiptLock>,
    remove_on_drop: bool,
}

#[derive(Debug)]
struct ReceiptLock(fs::File);

impl ReceiptLock {
    fn acquire(file: fs::File) -> io::Result<Self> {
        file.try_lock()?;
        Ok(Self(file))
    }
}

impl Drop for ReceiptLock {
    fn drop(&mut self) {
        // A child between fork and exec may still hold a duplicate when the
        // last Scratch owner leaves. Closing our descriptor alone can leave
        // the receipt locked across an immediate reopen.
        let _ = self.0.unlock();
    }
}

impl PartialEq for Scratch {
    fn eq(&self, other: &Self) -> bool {
        self.work == other.work
    }
}

impl Eq for Scratch {}

/// Issuance and disk care must agree on the complete local conversation key.
pub fn session_key(
    profile: &Path,
    backend: super::BackendId,
    account: Option<&str>,
    session: &str,
) -> Option<String> {
    (!session.is_empty())
        .then(|| serde_json::json!([profile, backend, account, session]).to_string())
}

pub fn marker_name(session: &str) -> String {
    format!("session-{}", crate::sha256_hex(session.as_bytes()))
}

fn intact(slot: &Path, marker: &Path, identity: &str) -> bool {
    slot.parent().is_some_and(private_root)
        && owner(slot).is_some()
        && directory(slot)
        && directory(&slot.join("work"))
        && worker::identity(slot).is_ok_and(|id| id == identity)
        && worker::receipt(marker)
        && fs::read_dir(slot).is_ok_and(|mut entries| {
            entries.all(|e| {
                e.is_ok_and(|entry| {
                    entry.file_name() == "work"
                        || entry.file_name() == worker::KEEP
                        || entry.path() == marker
                })
            })
        })
}

fn directory(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && !linked(&m))
        && fs::canonicalize(path).is_ok_and(|real| real == path)
}

fn changed() -> io::Error {
    io::Error::other("Worker scratch directory changed")
}

fn cleanup(run: impl FnOnce() + Send + 'static) {
    if let Ok(runtime) = tokio::runtime::Handle::try_current() {
        runtime.spawn_blocking(run);
    } else {
        run();
    }
}

// On Unix remove_dir_all uses directory-relative traversal without following links.
// On Windows explicitly treat *every* reparse point as a leaf, including junctions.
fn remove_directory(path: &Path) -> io::Result<()> {
    if !directory(path) {
        return Err(changed());
    }
    #[cfg(unix)]
    {
        fs::remove_dir_all(path)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
        // Deny rename while walking this directory. Open the entry itself.
        let handle = fs::OpenOptions::new()
            .access_mode(0)
            .share_mode(1)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        let meta = handle.metadata()?;
        if linked(&meta) || !meta.is_dir() {
            return Err(changed());
        }
        for entry in fs::read_dir(path)? {
            let child = entry?.path();
            let meta = fs::symlink_metadata(&child)?;
            if linked(&meta) {
                if meta.file_attributes() & FILE_ATTRIBUTE_DIRECTORY != 0 {
                    fs::remove_dir(child)?;
                } else {
                    fs::remove_file(child)?;
                }
            } else if meta.is_dir() {
                remove_directory(&child)?;
            } else {
                crate::disk::tree::unlink(&child, &meta)?;
            }
        }
        drop(handle);
        fs::remove_dir(path)
    }
}

fn remove_slot(slot: &Path, identity: &str, after_check: impl FnOnce()) {
    let closed = slot.join(worker::CLOSED);
    if intact(slot, &closed, identity) && fs::read_to_string(closed).is_ok_and(|id| id == identity)
    {
        after_check();
        match worker::remove_closed(slot, identity) {
            Ok(true) => worker::removed(slot, "session-closed"),
            Ok(false) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => eprintln!("Worker scratch cleanup failed: {error}"),
        }
    }
}

impl Scratch {
    pub fn new() -> io::Result<Self> {
        Self::new_in(&std::env::temp_dir())
    }

    pub(crate) fn remove_copy(&self, target: &Path) -> io::Result<()> {
        if target.parent() != Some(&self.work) || !self.can_remove() {
            return Err(changed());
        }
        remove_directory(target)
    }

    fn new_in(temp: &Path) -> io::Result<Self> {
        Self::open(temp, None, true)
    }

    /// Hosted lanes outlive the core. Only an explicit close releases them.
    pub fn for_session(session: Option<&str>) -> io::Result<Self> {
        Self::open(&std::env::temp_dir(), session, false)
    }

    #[cfg(test)]
    pub(crate) fn test_session(temp: &Path, session: &str) -> io::Result<Self> {
        Self::open(temp, Some(session), false)
    }

    fn open(temp: &Path, session: Option<&str>, remove_on_drop: bool) -> io::Result<Self> {
        let base = fs::canonicalize(temp)?.join(ROOT);
        #[cfg(unix)]
        let created = {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new().mode(0o700).create(&base)
        };
        #[cfg(windows)]
        let created = fs::create_dir(&base);
        if let Err(error) = created
            && error.kind() != io::ErrorKind::AlreadyExists
        {
            return Err(error);
        }
        if !private_root(&base) {
            return Err(changed());
        }
        let name = session.map(marker_name);
        if let Some(name) = &name {
            let mut found = None;
            for entry in fs::read_dir(&base)? {
                let slot = entry?.path();
                if owner(&slot).is_none() || !directory(&slot) {
                    continue;
                }
                let marker = slot.join(name);
                if !marker.try_exists()? {
                    continue;
                }
                let identity = worker::identity(&slot)?;
                if found.is_some() || !intact(&slot, &marker, &identity) {
                    return Err(changed());
                }
                let file = fs::File::options().read(true).write(true).open(&marker)?;
                let mut lock = ReceiptLock::acquire(file)?;
                let mut saved = [0; 64];
                lock.0.read_exact(&mut saved)?;
                if saved != identity.as_bytes() || !intact(&slot, &marker, &identity) {
                    return Err(changed());
                }
                found = Some(Self {
                    work: slot.join("work"),
                    lease: Mutex::new(Lease {
                        marker,
                        identity,
                        lock: Some(lock),
                        remove_on_drop,
                    }),
                });
            }
            if let Some(dir) = found {
                return Ok(dir);
            }
        }
        let prefix = format!("{}-", std::process::id());
        let mut builder = tempfile::Builder::new();
        builder.prefix(&prefix).rand_bytes(RANDOM);
        let root = builder.tempdir_in(&base)?;
        let path = root.path().join("work");
        fs::create_dir(&path)?;
        if path.to_str().is_none() || !directory(&path) {
            return Err(changed());
        }
        let identity = worker::identity(root.path())?;
        let marker = root.path().join(name.as_deref().unwrap_or("pending"));
        let mut lock = ReceiptLock::acquire(fs::File::create_new(&marker)?)?;
        lock.0.write_all(identity.as_bytes())?;
        let _ = root.keep();
        Ok(Self {
            work: path,
            lease: Mutex::new(Lease {
                marker,
                identity,
                lock: Some(lock),
                remove_on_drop,
            }),
        })
    }

    /// The provider can name the conversation after its first prompt.
    /// Move only the locked receipt, never the path handed to the worker.
    pub fn bind(&self, session: &str) -> io::Result<()> {
        let slot = self.work.parent().ok_or_else(changed)?;
        let next = slot.join(marker_name(session));
        let mut lease = self.lease.relock();
        if lease.marker != next {
            if !intact(slot, &lease.marker, &lease.identity) {
                return Err(changed());
            }
            fs::rename(&lease.marker, &next)?;
            lease.marker = next;
        }
        Ok(())
    }

    pub fn remove_on_drop(&self, remove: bool) {
        self.lease.relock().remove_on_drop = remove;
    }

    pub fn path(&self) -> String {
        spelled(&self.work)
    }

    // KEEP protects the contents from cleanup. The host's lease still
    // identifies this conversation's writable root after a resume.
    pub(crate) fn valid(&self) -> bool {
        let lease = self.lease.relock();
        lease.lock.is_some()
            && self
                .work
                .parent()
                .is_some_and(|slot| intact(slot, &lease.marker, &lease.identity))
    }

    fn can_remove(&self) -> bool {
        self.valid() && self.work.parent().is_some_and(|slot| !worker::keep(slot))
    }

    // A rejected deletion must not fall back to an AutoApprove shell. Look for
    // both shell commands and common deletion functions used from scripts.
    pub(crate) fn mentions_deletion(&self, command: &str) -> bool {
        let normalize = |s: &str| {
            let mut normalized = String::with_capacity(s.len());
            for c in s.chars() {
                match c {
                    '/' | '\\' if normalized.ends_with('/') => continue,
                    '/' | '\\' => normalized.push('/'),
                    _ => normalized.push(c.to_ascii_lowercase()),
                }
            }
            normalized
        };
        let lower = normalize(command);
        (lower.contains(&ENV.to_ascii_lowercase()) || lower.contains(&normalize(&self.path())))
            && lower
                .split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_'))
                .any(|word| {
                    matches!(
                        word,
                        "rm" | "remove-item"
                            | "ri"
                            | "rmdir"
                            | "rd"
                            | "del"
                            | "erase"
                            | "-delete"
                            | "delete"
                            | "unlink"
                            | "unlinksync"
                            | "rmtree"
                            | "rmsync"
                            | "rmdirsync"
                            | "remove_dir_all"
                            | "remove_dir"
                            | "remove_file"
                            | "remove"
                    )
                })
    }

    // A single literal copy name. Never authorize a shell, aliases, multiple operands,
    // substitutions, wildcards or traversal through an intermediate link.
    pub(crate) fn target(&self, command: &str) -> Option<PathBuf> {
        let (arg, var) = if let Some(rest) = command.strip_prefix("rm -rf ") {
            (
                rest.strip_prefix("-- ").unwrap_or(rest),
                "$MOMO_SCRATCH_DIR",
            )
        } else {
            let rest = command.strip_prefix("Remove-Item ")?;
            let rest = rest
                .strip_prefix("-Recurse -Force ")
                .or_else(|| rest.strip_prefix("-Recurse "))
                .or_else(|| rest.strip_suffix(" -Recurse -Force"))
                .or_else(|| rest.strip_suffix(" -Recurse"))?;
            (
                rest.strip_prefix("-LiteralPath ").unwrap_or(rest),
                "$env:MOMO_SCRATCH_DIR",
            )
        };
        if arg.starts_with('\'') && arg.contains(var) {
            return None;
        }
        let arg = arg
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .or_else(|| arg.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
            .unwrap_or(arg);
        let name = arg
            .strip_prefix(var)
            .or_else(|| arg.strip_prefix(&self.path()))?
            .strip_prefix(['/', '\\'])?;
        if name.is_empty()
            || name.ends_with('.')
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            return None;
        }
        let target = self.work.join(name);
        (self.can_remove() && directory(&target)).then_some(target)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let mut lease = self.lease.relock();
        let slot = self
            .work
            .parent()
            .expect("issued scratch parent")
            .to_owned();
        if worker::keep(&slot) {
            return;
        }
        if !lease.remove_on_drop {
            worker::kept(&slot, "session-retained");
            return;
        }
        if intact(&slot, &lease.marker, &lease.identity)
            && fs::rename(&lease.marker, slot.join(worker::CLOSED)).is_ok()
        {
            drop(lease.lock.take());
            let identity = lease.identity.clone();
            cleanup(move || remove_slot(&slot, &identity, || {}));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Windows junctions need no Developer Mode or symlink privilege.
    fn directory_link(target: &Path, link: &Path) {
        #[cfg(windows)]
        crate::sys::junction(target, link).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
    }

    #[test]
    fn worker_scratch_does_not_enter_links_in_a_copy_or_at_the_shared_root() {
        let temp = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let keep = outside.path().join("keep");
        fs::create_dir(&keep).unwrap();
        let scratch = Scratch::new_in(temp.path()).unwrap();
        let copy = scratch.work.join("copy");
        fs::create_dir(&copy).unwrap();
        directory_link(outside.path(), &copy.join("nested"));
        scratch.remove_copy(&copy).unwrap();
        assert!(keep.is_dir() && !copy.exists());
        directory_link(outside.path(), &scratch.work.join("nested"));
        drop(scratch);
        assert!(keep.is_dir());
        let root = temp.path().join(ROOT);
        fs::remove_dir(&root).unwrap();
        directory_link(outside.path(), &root);
        assert!(Scratch::new_in(temp.path()).is_err());
        assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 1);
    }

    #[test]
    fn worker_scratch_rechecks_the_approved_leaf_when_deletion_runs() {
        let scratch = Scratch::new().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let keep = outside.path().join("keep");
        fs::create_dir(&keep).unwrap();
        let copy = scratch.work.join("copy");
        fs::create_dir(&copy).unwrap();
        let target = scratch.target("rm -rf $MOMO_SCRATCH_DIR/copy").unwrap();
        fs::remove_dir(&copy).unwrap();
        directory_link(outside.path(), &copy);
        assert!(scratch.remove_copy(&target).is_err());
        assert!(linked(&fs::symlink_metadata(&copy).unwrap()));
        assert!(keep.exists());
        assert!(scratch.remove_copy(&keep).is_err());
        assert!(scratch.remove_copy(&scratch.work).is_err());
    }

    #[test]
    fn worker_scratch_blocks_escaped_literal_paths_in_scripts() {
        let scratch = Scratch::new().unwrap();
        let escaped = scratch.path().replace(['/', '\\'], r"\\");
        for command in [
            format!(r#"shutil.rmtree("{escaped}")"#),
            format!(r#"fs.rmSync("{escaped}")"#),
            format!(r#"std::fs::remove_dir_all("{escaped}")"#),
        ] {
            assert!(scratch.mentions_deletion(&command), "{command}");
            assert!(scratch.target(&command).is_none());
        }
    }

    #[test]
    fn worker_scratch_blocks_alternate_deletions_and_path_separators() {
        let scratch = Scratch::new().unwrap();
        for cmd in [
            "find $MOMO_SCRATCH_DIR -delete",
            "unlink $MOMO_SCRATCH_DIR/copy",
            "shutil.rmtree(os.environ['MOMO_SCRATCH_DIR'])",
            "fs.rmSync(process.env.MOMO_SCRATCH_DIR)",
            "std::fs::remove_dir_all(MOMO_SCRATCH_DIR)",
            &format!("rm -rf {}/../", scratch.path().replace('\\', "/")),
            &format!(
                "Remove-Item -Recurse {}\\..",
                scratch.path().replace('/', "\\")
            ),
        ] {
            assert!(scratch.mentions_deletion(cmd), "{cmd}");
            assert!(scratch.target(cmd).is_none());
        }
        assert!(!scratch.mentions_deletion("find $MOMO_SCRATCH_DIR -type f"));
    }

    #[test]
    fn worker_scratch_reopens_with_a_duplicate_handle_only_after_the_last_owner_leaves() {
        use std::sync::Arc;

        let temp = tempfile::tempdir().unwrap();
        let open = || Scratch::test_session(temp.path(), "worker");
        let scratch = Arc::new(Scratch::open(temp.path(), None, false).unwrap());
        scratch.bind("worker").unwrap();
        let work = scratch.work.clone();
        // A fork on another thread can keep this descriptor until exec.
        let duplicate = {
            let lease = scratch.lease.relock();
            lease.lock.as_ref().unwrap().0.try_clone().unwrap()
        };
        let active = Arc::clone(&scratch);
        drop(scratch);
        assert_eq!(open().unwrap_err().kind(), io::ErrorKind::WouldBlock);
        drop(active);
        let resumed = open().unwrap();
        assert_eq!(resumed.work, work);
        assert_eq!(open().unwrap_err().kind(), io::ErrorKind::WouldBlock);
        drop(duplicate);
        assert_eq!(open().unwrap_err().kind(), io::ErrorKind::WouldBlock);
    }

    #[test]
    fn worker_scratch_restart_reclaims_the_lease_after_a_process_dies_without_drop() {
        const CHILD: &str = "MOMO_TEST_SCRATCH_RESTART";
        if let Some(temp) = std::env::var_os(CHILD) {
            let dir = Scratch::open(Path::new(&temp), None, false).unwrap();
            dir.bind("pending-thread").unwrap();
            dir.bind("provider-thread").unwrap();
            fs::write(dir.work.join("progress"), dir.path()).unwrap();
            std::mem::forget(dir);
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--exact")
            .arg(std::thread::current().name().unwrap())
            .env(CHILD, temp.path())
            .spawn()
            .unwrap();
        let pid = child.id();
        assert!(child.wait().unwrap().success());
        let open = || Scratch::open(temp.path(), Some("provider-thread"), false);
        let dir = open().unwrap();
        assert_eq!(owner(dir.work.parent().unwrap()), Some(pid));
        assert_eq!(
            fs::read_to_string(dir.work.join("progress")).unwrap(),
            dir.path()
        );
        assert!(open().is_err(), "a second lane cannot borrow the lease");
        let other = Scratch::open(temp.path(), Some("pending-thread"), false).unwrap();
        assert_ne!(other, dir);
        other.remove_on_drop(true);
        drop(other);
        let work = dir.work.clone();
        dir.remove_on_drop(true);
        drop(dir);
        assert!(!work.exists());
    }

    #[test]
    fn worker_scratch_interrupted_reopen_requires_the_session_receipt() {
        for state in ["bound", "closed", worker::CLOSED, "unmarked"] {
            let temp = tempfile::tempdir().unwrap();
            let open = || Scratch::open(temp.path(), Some("worker"), false).unwrap();
            let scratch = open();
            let path = scratch.work.clone();
            let marker = scratch.lease.relock().marker.clone();
            drop(scratch);
            match state {
                "closed" | worker::CLOSED => {
                    fs::rename(&marker, marker.with_file_name(state)).unwrap()
                }
                "unmarked" => fs::remove_file(marker).unwrap(),
                _ => {}
            }
            fs::write(path.join("first"), "first").unwrap();
            fs::write(path.join("second"), "remaining").unwrap();
            fs::remove_file(path.join("first")).unwrap();
            let reopened = open();
            assert_eq!(reopened.work == path, state == "bound");
            assert_eq!(
                fs::read_to_string(path.join("second")).unwrap(),
                "remaining"
            );
        }
    }

    #[test]
    fn worker_scratch_keep_survives_close_and_reopens_in_place() {
        for location in ["work/KEEP.txt", "KEEP.txt"] {
            let temp = tempfile::tempdir().unwrap();
            let open = || Scratch::open(temp.path(), Some("worker"), true).unwrap();
            let scratch = open();
            let path = scratch.work.clone();
            let keep = path.parent().unwrap().join(location);
            fs::write(&keep, "retain").unwrap();
            fs::write(path.join("progress"), "draft").unwrap();
            drop(scratch);
            assert_eq!(fs::read_to_string(&keep).unwrap(), "retain");
            assert_eq!(fs::read_to_string(path.join("progress")).unwrap(), "draft");
            assert_eq!(open().work, path);
        }
    }

    #[test]
    fn worker_scratch_keep_after_validation_prevents_even_partial_removal() {
        for location in ["work/KEEP.txt", "KEEP.txt"] {
            let temp = tempfile::tempdir().unwrap();
            let scratch = Scratch::open(temp.path(), Some("worker"), false).unwrap();
            let slot = scratch.work.parent().unwrap().to_owned();
            let marker = scratch.lease.relock().marker.clone();
            let identity = worker::identity(&slot).unwrap();
            drop(scratch);
            fs::rename(marker, slot.join(worker::CLOSED)).unwrap();
            fs::write(slot.join("work/progress"), "draft").unwrap();
            remove_slot(&slot, &identity, || {
                fs::write(slot.join(location), "retain").unwrap()
            });
            assert_eq!(
                fs::read_to_string(slot.join("work/progress")).unwrap(),
                "draft"
            );
            assert!(slot.join(location).exists());
            assert!(slot.join(worker::CLOSED).exists());
        }
    }

    #[test]
    fn worker_scratch_replacement_after_the_final_check_survives_cleanup() {
        let temp = tempfile::tempdir().unwrap();
        let old = Scratch::open(temp.path(), Some("old"), false).unwrap();
        let slot = old.work.parent().unwrap().to_owned();
        let identity = worker::identity(&slot).unwrap();
        let marker = old.lease.relock().marker.clone();
        drop(old);
        fs::rename(marker, slot.join(worker::CLOSED)).unwrap();
        let other = Scratch::open(temp.path(), Some("other"), false).unwrap();
        let other_slot = other.work.parent().unwrap().to_owned();
        fs::write(other.work.join("progress"), "unrelated").unwrap();
        drop(other);
        remove_slot(&slot, &identity, || {
            fs::rename(&slot, temp.path().join("moved")).unwrap();
            fs::rename(&other_slot, &slot).unwrap();
        });
        assert!(
            slot.join("work/progress").is_file(),
            "deleted a replacement slot"
        );
    }

    #[test]
    fn worker_scratch_restart_never_adopts_or_deletes_a_replaced_work_directory() {
        let temp = tempfile::tempdir().unwrap();
        let open = || Scratch::open(temp.path(), Some("worker"), false);
        let dir = open().unwrap();
        let work = dir.work.clone();
        fs::rename(&work, temp.path().join("original")).unwrap();
        fs::create_dir(&work).unwrap();
        fs::write(work.join("keep"), "unrelated").unwrap();
        dir.remove_on_drop(true);
        drop(dir);
        assert!(open().is_err());
        assert_eq!(fs::read_to_string(work.join("keep")).unwrap(), "unrelated");
    }

    #[test]
    fn creating_a_worker_leaves_exited_owners_to_the_guarded_sweep() {
        const CHILD: &str = "MOMO_TEST_WORKER_SCRATCH_CHILD";
        if let Some(temp) = std::env::var_os(CHILD) {
            let abandoned = Scratch::new_in(Path::new(&temp)).unwrap();
            fs::create_dir(abandoned.work.join("abandoned")).unwrap();
            std::mem::forget(abandoned);
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let live = Scratch::new_in(temp.path()).unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--exact")
            .arg(std::thread::current().name().unwrap())
            .env(CHILD, temp.path())
            .spawn()
            .unwrap();
        let pid = child.id();
        assert!(child.wait().unwrap().success());
        let root = live.work.parent().unwrap().parent().unwrap();
        let abandoned = fs::read_dir(root)
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .find(|dir| dir.join("work/abandoned").is_dir())
            .unwrap();
        let unknown = root.join(format!("{pid}-not-a-generated-name"));
        fs::create_dir(&unknown).unwrap();
        let fake = root.join(format!("{pid}-{}", "z".repeat(RANDOM)));
        let outside = tempfile::tempdir().unwrap();
        let keep = outside.path().join("keep");
        fs::create_dir(&keep).unwrap();
        directory_link(outside.path(), &fake);
        let next = Scratch::new_in(temp.path()).unwrap();
        assert!(keep.exists() && linked(&fs::symlink_metadata(&fake).unwrap()));
        assert_eq!(owner(&abandoned), Some(pid));
        assert!(abandoned.join("work/abandoned").is_dir());
        assert!(unknown.exists() && live.valid() && next.valid());
    }

    #[test]
    fn worker_scratch_replaced_by_a_link_never_authorizes_a_delete() {
        let scratch = Scratch::new().unwrap();
        let sibling = Scratch::new().unwrap();
        let outside = sibling.work.join("copy");
        fs::create_dir(&outside).unwrap();
        fs::remove_dir(&scratch.work).unwrap();
        directory_link(&sibling.work, &scratch.work);
        let command = "rm -rf $MOMO_SCRATCH_DIR/copy";
        assert!(scratch.target(command).is_none());
        assert!(scratch.mentions_deletion(command));
        drop(scratch);
        assert!(outside.exists());
    }

    #[test]
    fn worker_scratch_cleanup_accepts_only_one_owned_directory() {
        let scratch = Scratch::new().unwrap();
        let other = Scratch::new().unwrap();
        let child = scratch.work.join("copy");
        fs::create_dir(&child).unwrap();
        for command in [
            r#"rm -rf -- "$MOMO_SCRATCH_DIR/copy""#.to_owned(),
            r#"Remove-Item -LiteralPath "$env:MOMO_SCRATCH_DIR\copy" -Recurse -Force"#.to_owned(),
            format!("rm -rf '{}'", spelled(&child)),
        ] {
            assert_eq!(scratch.target(&command), Some(child.clone()));
        }
        for command in [
            "rm -rf /",
            "rm -rf ~",
            "rm -rf .",
            "rm -rf $MOMO_SCRATCH_DIR",
            "rm -rf $MOMO_SCRATCH_DIR/..",
            "rm -rf $MOMO_SCRATCH_DIR/*",
            "rm -rf $MOMO_SCRATCH_DIR/copy && echo bad",
            "rm -rf $MOMO_SCRATCH_DIR/copy /",
            "Remove-Item -Recurse $env:TEMP",
            "Remove-Item -Recurse $env:MOMO_SCRATCH_DIR/../copy",
            "Remove-Item -Recurse $env:MOMO_SCRATCH_DIR/copy;exit",
            &format!("rm -rf '{}'", other.work.display()),
        ] {
            assert!(scratch.target(command).is_none(), "{command}");
        }
        let link = scratch.work.join("link");
        directory_link(&other.work, &link);
        assert!(scratch.target("rm -rf $MOMO_SCRATCH_DIR/link").is_none());
        drop(scratch);
        assert!(!child.exists());
        assert!(other.work.is_dir());
    }
}
