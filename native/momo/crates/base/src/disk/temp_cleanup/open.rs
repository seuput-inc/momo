//! A process can open a generated file from a different working directory.
//! For temp files compare identities. For a checkout also check paths
//! outside the build outputs, including source files held open by a review.
//! Paths never enter the logs or leave this check.
pub(super) use momo_checks::open_files::files;
use momo_checks::open_files::{inventory, named_listing};
use std::{os::fd::RawFd, path::Path};

pub(in crate::disk) fn busy(roots: &[&Path], exempt: &[RawFd]) -> bool {
    let read = named_listing;
    #[cfg(any(test, feature = "test-support"))]
    let read = || stand_in::listing(roots).unwrap_or_else(read);
    !inventory(
        std::process::id(),
        exempt,
        Some(&|path| roots.iter().any(|folder| crate::paths::holds(folder, path))),
        read,
    )
    .is_ok_and(|held| held.is_empty())
}

/// Any process of this user can spoil the real listing while it is read, so a test of what a cleanup does with one
/// shows its own checkout a made listing (#1355). It goes through the same retries and the same parser, and every
/// other folder still gets the real one. Compiled out of every build that ships.
#[cfg(any(test, feature = "test-support"))]
pub mod stand_in {
    use crate::relock::Relock;
    use std::{
        collections::VecDeque,
        path::{Path, PathBuf},
        sync::Mutex,
    };

    #[derive(Clone, Copy)]
    pub enum Files {
        /// A whole listing in which nobody has a file of the checkout open.
        Unused,
        /// A whole listing in which another process reads a file there (in the last folder that was moved out, if any).
        Reader,
        /// A listing in which another process closed a descriptor while it was read.
        Partial,
        /// The command failed.
        Failed,
    }

    struct Shown {
        folder: PathBuf,
        next: VecDeque<Files>,
        reads: usize,
    }

    static SHOWN: Mutex<Vec<Shown>> = Mutex::new(Vec::new());

    /// The made listings of one checkout, until it is dropped.
    #[must_use]
    pub struct Listed(PathBuf);

    /// Each read of `folder` (its real path) gets the next of `files`, and the last one from then on.
    pub fn show(folder: &Path, files: &[Files]) -> Listed {
        assert!(!files.is_empty());
        let mut shown = SHOWN.relock();
        assert!(shown.iter().all(|at| at.folder != folder));
        shown.push(Shown {
            folder: folder.to_owned(),
            next: files.iter().copied().collect(),
            reads: 0,
        });
        Listed(folder.to_owned())
    }

    impl Listed {
        pub fn reads(&self) -> usize {
            let shown = SHOWN.relock();
            shown.iter().find(|at| at.folder == self.0).unwrap().reads
        }
    }

    impl Drop for Listed {
        fn drop(&mut self) {
            SHOWN.relock().retain(|at| at.folder != self.0);
        }
    }

    /// None when no test shows this checkout anything: the real listing is read.
    pub(super) fn listing(roots: &[&Path]) -> Option<Option<Vec<u8>>> {
        let files = {
            let mut shown = SHOWN.relock();
            let at = shown
                .iter_mut()
                .find(|at| roots.first() == Some(&at.folder.as_path()))?;
            at.reads += 1;
            match at.next.len() {
                1 => at.next[0],
                _ => at.next.pop_front()?,
            }
        };
        let own = std::process::id();
        let row = match files {
            Files::Unused => String::new(),
            Files::Reader => {
                let held = roots.last()?.join("held");
                format!("f9\0tREG\0D0x1\0i3\0n{}\0\n", held.display())
            }
            Files::Partial => "f9\0\n".to_owned(),
            Files::Failed => return Some(None),
        };
        let listing = format!(
            "p{own}\0\nfcwd\0tDIR\0D0x1\0i2\0n/\0\np{}\0\n{row}",
            own + 1
        );
        Some(Some(listing.into_bytes()))
    }
}

#[test]
fn checkout_readers_include_reviews_but_not_other_folders_or_our_own_cargo_locks() {
    let listing = "p11\0\nfcwd\0tDIR\0D0x10\0i5\0n/a/worker-2\0\nf6\0tREG\0D0x10\0i7\0n/a/worker/.cargo-lock\0\np12\0\nf6\0tREG\0D0x10\0i8\0n/a/모모/src/file\0\n";
    let held = |root: &str| {
        inventory(
            11,
            &[6],
            Some(&|path| crate::paths::holds(Path::new(root), path)),
            || Some(listing.as_bytes().to_vec()),
        )
        .unwrap()
    };
    assert!(held("/a/worker").is_empty());
    assert!(held("/a/모모").contains(&[0, 16, 0, 8]));
    assert_eq!(held("/a").len(), 2);
}
