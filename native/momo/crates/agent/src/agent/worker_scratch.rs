//! A private temporary root per lane. Only the host creates a Scratch.
//! Never recover deletion authority from a journal, tool arguments or environment.
use momo_base::fs::disk::{linked, spelled};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

pub const ENV: &str = "MOMO_SCRATCH_DIR";

#[derive(Debug, PartialEq, Eq)]
pub struct Scratch(PathBuf);

fn directory(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && !linked(&m))
        && fs::canonicalize(path).is_ok_and(|real| real == path)
}

const ROOT: &str = "momo-worker-scratch";
const RANDOM: usize = 20;

fn changed() -> io::Error {
    io::Error::other("Worker scratch directory changed")
}

// A shared system temp folder may already contain someone else's directory.
fn private_root(path: &Path) -> bool {
    let valid = path.file_name().is_some_and(|name| name == ROOT) && directory(path);
    #[cfg(windows)]
    {
        valid
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if !valid {
            return false;
        }
        #[cfg(target_os = "macos")]
        let uid = crate::sys::own_uid();
        #[cfg(not(target_os = "macos"))]
        let Ok(uid) = fs::metadata("/proc/self").map(|m| m.uid()) else {
            return false;
        };
        fs::symlink_metadata(path).is_ok_and(|m| m.uid() == uid && m.mode() & 0o077 == 0)
    }
}

fn owner(slot: &Path) -> Option<u32> {
    let (id, nonce) = slot.file_name()?.to_str()?.split_once('-')?;
    let pid = id.parse::<u32>().ok()?;
    (pid != 0
        && id == pid.to_string()
        && nonce.len() == RANDOM
        && nonce.bytes().all(|b| b.is_ascii_alphanumeric()))
    .then_some(pid)
}

fn exited(pid: u32) -> bool {
    #[cfg(unix)]
    {
        i32::try_from(pid).is_ok() && !crate::sys::alive(pid)
    }
    #[cfg(windows)]
    {
        matches!(crate::sys::process_started_ms(pid), Ok(None))
    }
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

fn remove_slot(slot: &Path) {
    if slot.parent().is_some_and(private_root)
        && owner(slot).is_some()
        && directory(slot)
        && let Err(error) = remove_directory(slot)
        && error.kind() != io::ErrorKind::NotFound
    {
        eprintln!("Worker scratch cleanup failed: {error}");
    }
}

fn sweep(root: &Path) {
    if !private_root(root) {
        return;
    }
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let slot = entry.path();
        if let Some(pid) = owner(&slot)
            && pid != std::process::id()
            && exited(pid)
        {
            remove_slot(&slot);
        }
    }
}

impl Scratch {
    pub fn new() -> io::Result<Self> {
        Self::new_in(&std::env::temp_dir())
    }

    pub(crate) fn remove_copy(&self, target: &Path) -> io::Result<()> {
        if target.parent() != Some(&self.0) || !self.valid() {
            return Err(changed());
        }
        remove_directory(target)
    }

    fn new_in(temp: &Path) -> io::Result<Self> {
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
        let prefix = format!("{}-", std::process::id());
        let mut builder = tempfile::Builder::new();
        builder.prefix(&prefix).rand_bytes(RANDOM);
        let root = builder.tempdir_in(&base)?;
        let path = root.path().join("work");
        fs::create_dir(&path)?;
        if path.to_str().is_none() || !directory(&path) {
            return Err(changed());
        }
        let _ = root.keep();
        cleanup(move || sweep(&base));
        Ok(Self(path))
    }

    pub fn path(&self) -> String {
        spelled(&self.0)
    }

    pub(crate) fn valid(&self) -> bool {
        self.0
            .parent()
            .is_some_and(|slot| slot.parent().is_some_and(private_root) && directory(slot))
            && directory(&self.0)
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
        let target = self.0.join(name);
        (self.valid() && directory(&target)).then_some(target)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let slot = self.0.parent().expect("issued scratch parent").to_owned();
        cleanup(move || remove_slot(&slot));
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
        let copy = scratch.0.join("copy");
        fs::create_dir(&copy).unwrap();
        directory_link(outside.path(), &copy.join("nested"));
        scratch.remove_copy(&copy).unwrap();
        assert!(keep.is_dir() && !copy.exists());
        directory_link(outside.path(), &scratch.0.join("nested"));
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
        let copy = scratch.0.join("copy");
        fs::create_dir(&copy).unwrap();
        let target = scratch.target("rm -rf $MOMO_SCRATCH_DIR/copy").unwrap();
        fs::remove_dir(&copy).unwrap();
        directory_link(outside.path(), &copy);
        assert!(scratch.remove_copy(&target).is_err());
        assert!(linked(&fs::symlink_metadata(&copy).unwrap()));
        assert!(keep.exists());
        assert!(scratch.remove_copy(&keep).is_err());
        assert!(scratch.remove_copy(&scratch.0).is_err());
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
    fn worker_scratch_sweeps_only_an_exited_owners_private_copy() {
        const CHILD: &str = "MOMO_TEST_WORKER_SCRATCH_CHILD";
        if let Some(temp) = std::env::var_os(CHILD) {
            let abandoned = Scratch::new_in(Path::new(&temp)).unwrap();
            fs::create_dir(abandoned.0.join("abandoned")).unwrap();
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
        let root = live.0.parent().unwrap().parent().unwrap();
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
        assert!(!abandoned.exists());
        assert!(unknown.exists() && live.valid() && next.valid());
    }

    #[test]
    fn worker_scratch_replaced_by_a_link_never_authorizes_a_delete() {
        let scratch = Scratch::new().unwrap();
        let sibling = Scratch::new().unwrap();
        let outside = sibling.0.join("copy");
        fs::create_dir(&outside).unwrap();
        fs::remove_dir(&scratch.0).unwrap();
        directory_link(&sibling.0, &scratch.0);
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
        let child = scratch.0.join("copy");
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
            &format!("rm -rf '{}'", other.0.display()),
        ] {
            assert!(scratch.target(command).is_none(), "{command}");
        }
        let link = scratch.0.join("link");
        directory_link(&other.0, &link);
        assert!(scratch.target("rm -rf $MOMO_SCRATCH_DIR/link").is_none());
        drop(scratch);
        assert!(!child.exists());
        assert!(other.0.is_dir());
    }
}
