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

impl Scratch {
    pub fn new() -> io::Result<Self> {
        let temp = fs::canonicalize(std::env::temp_dir())?;
        let mut builder = tempfile::Builder::new();
        builder.prefix("momo-worker-").rand_bytes(20);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(fs::Permissions::from_mode(0o700));
        }
        let root = builder.tempdir_in(temp)?;
        let path = root.path().join("work");
        fs::create_dir(&path)?;
        if path.to_str().is_none() || !directory(&path) {
            return Err(io::Error::other("Invalid scratch directory"));
        }
        let _ = root.keep();
        Ok(Self(path))
    }

    pub fn path(&self) -> String {
        spelled(&self.0)
    }

    pub(crate) fn valid(&self) -> bool {
        self.0.parent().is_some_and(directory) && directory(&self.0)
    }

    // Fail closed if a scratch deletion did not match the native operation. In
    // particular, AutoApprove must not hand a rejected traversal to the shell.
    pub(crate) fn mentions_deletion(&self, command: &str) -> bool {
        let lower = command.to_ascii_lowercase();
        (lower.contains(&ENV.to_ascii_lowercase())
            || lower.contains(&self.path().to_ascii_lowercase()))
            && lower
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
                .any(|word| {
                    matches!(
                        word,
                        "rm" | "remove-item" | "ri" | "rmdir" | "rd" | "del" | "erase"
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
        // The private root is a direct child of the canonical OS temp folder.
        // remove_dir_all unlinks descendant symlinks/junctions without entering them.
        let root = self.0.parent().expect("issued scratch parent").to_owned();
        let remove = move || {
            if directory(&root)
                && let Err(error) = fs::remove_dir_all(&root)
            {
                eprintln!("Worker scratch cleanup failed: {error}");
            }
        };
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn_blocking(remove);
        } else {
            remove();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_scratch_replaced_by_a_link_never_authorizes_a_delete() {
        let scratch = Scratch::new().unwrap();
        let sibling = Scratch::new().unwrap();
        let outside = sibling.0.join("copy");
        fs::create_dir(&outside).unwrap();
        fs::remove_dir(&scratch.0).unwrap();
        if momo_base::fs::disk::test_symlink(&sibling.0, &scratch.0) {
            let command = "rm -rf $MOMO_SCRATCH_DIR/copy";
            assert!(scratch.target(command).is_none());
            assert!(scratch.mentions_deletion(command));
            drop(scratch);
            assert!(outside.exists());
        }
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
        if momo_base::fs::disk::test_symlink(&other.0, &link) {
            assert!(scratch.target("rm -rf $MOMO_SCRATCH_DIR/link").is_none());
        }
        drop(scratch);
        assert!(!child.exists());
        assert!(other.0.is_dir());
    }
}
