//! A process can open a generated file from a different working directory.
//! For temp files compare identities. For a checkout also check paths
//! outside the build outputs, including source files held open by a review.
//! Paths never enter the logs or leave this check.
use super::RootId;
use std::{collections::HashSet, os::fd::RawFd, path::Path, process::Command};

pub(super) fn files(exempt: &[RawFd]) -> Result<HashSet<RootId>, &'static str> {
    inventory(std::process::id(), exempt, &[], || listing("-F0pftiD"))
}

pub(in crate::disk) fn busy(roots: &[&Path], exempt: &[RawFd]) -> bool {
    let read = || listing("-F0pftiDn");
    #[cfg(any(test, feature = "test-support"))]
    let read = || stand_in::listing(roots).unwrap_or_else(read);
    !inventory(std::process::id(), exempt, roots, read).is_ok_and(|held| held.is_empty())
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

fn listing(fields: &str) -> Option<Vec<u8>> {
    let output = Command::new("/usr/sbin/lsof")
        .env_clear()
        .env("LC_ALL", "en_US.UTF-8")
        .args([
            "-nP",
            "-l",
            "-a",
            "-u",
            &crate::sys::own_uid().to_string(),
            fields,
        ])
        .output()
        .ok()?;
    (output.status.success() && output.stderr.is_empty()).then_some(output.stdout)
}

fn inventory(
    own: u32,
    exempt: &[RawFd],
    roots: &[&Path],
    mut read: impl FnMut() -> Option<Vec<u8>>,
) -> Result<HashSet<RootId>, &'static str> {
    // A descriptor can close while lsof is listing it, leaving just its
    // number. Require one complete snapshot. Never combine partial results
    // or retry a known reader or a failed command.
    for _ in 0..3 {
        let listing = read().ok_or("process_check_failed")?;
        if let Some(held) = parse(&listing, own, exempt, roots) {
            return Ok(held);
        }
    }
    Err("process_check_failed")
}

fn parse(output: &[u8], own: u32, exempt: &[RawFd], roots: &[&Path]) -> Option<HashSet<RootId>> {
    let mut held = HashSet::new();
    let mut pid = None;
    let mut seen = false;
    for row in std::str::from_utf8(output)
        .ok()?
        .strip_suffix('\n')?
        .split('\n')
    {
        let mut fields = row.strip_suffix('\0')?.split('\0');
        let first = fields.next()?;
        if let Some(id) = first.strip_prefix('p') {
            pid = Some(id.parse::<u32>().ok()?);
            continue;
        }
        let fd = first.strip_prefix('f')?;
        let kind = fields.next()?.strip_prefix('t')?;
        if !matches!(kind, "REG" | "DIR" | "LINK") {
            continue;
        }
        let device = u64::from_str_radix(fields.next()?.strip_prefix("D0x")?, 16).ok()?;
        let inode = fields.next()?.strip_prefix('i')?.parse::<u64>().ok()?;
        if pid? == own {
            seen = true;
            if fd.parse::<RawFd>().is_ok_and(|n| exempt.contains(&n)) {
                continue;
            }
        }
        if !roots.is_empty() {
            let path = Path::new(fields.next()?.strip_prefix('n')?);
            if !path.is_absolute() {
                return None;
            }
            if !roots.iter().any(|folder| crate::paths::holds(folder, path)) {
                continue;
            }
        }
        held.insert([
            (device >> 32) as u32,
            device as u32,
            (inode >> 32) as u32,
            inode as u32,
        ]);
    }
    seen.then_some(held)
}

#[test]
fn a_disappearing_descriptor_needs_a_fresh_complete_inventory() {
    let partial = b"p11\0\nfcwd\0tDIR\0D0x10\0i5\0\nf6\0\n".to_vec();
    let fresh = b"p11\0\nfcwd\0tDIR\0D0x10\0i5\0\np12\0\nf6\0tREG\0D0x10\0i8\0\n".to_vec();
    let mut snapshots = [partial.clone(), fresh.clone()].into_iter();
    let held = inventory(11, &[6], &[], || snapshots.next()).unwrap();
    assert!(held.contains(&[0, 16, 0, 8]));

    let mut reads = 0;
    assert!(
        inventory(11, &[], &[], || {
            reads += 1;
            assert!(reads <= 3);
            Some(partial.clone())
        })
        .is_err()
    );
    let mut broken = [None, Some(fresh)].into_iter();
    assert!(inventory(11, &[], &[], || broken.next().unwrap()).is_err());
}

#[test]
fn only_known_own_descriptors_are_exempt_and_partial_listings_are_unsafe() {
    let sample =
        b"p11\0\nfcwd\0tDIR\0D0x10\0i5\0\nf6\0tREG\0D0x10\0i7\0\np12\0\nf6\0tREG\0D0x10\0i8\0\n";
    let held = parse(sample, 11, &[6], &[]).unwrap();
    assert!(held.contains(&[0, 16, 0, 5]));
    assert!(!held.contains(&[0, 16, 0, 7]));
    assert!(held.contains(&[0, 16, 0, 8]));
    assert!(parse(sample, 13, &[], &[]).is_none());
    assert!(parse(&sample[..sample.len() - 3], 11, &[], &[]).is_none());
    assert!(parse(b"p11\0\nf1\0tREG\0D0x10\0\n", 11, &[], &[]).is_none());
}

#[test]
fn checkout_readers_include_reviews_but_not_other_folders_or_our_own_cargo_locks() {
    let listing = "p11\0\nfcwd\0tDIR\0D0x10\0i5\0n/a/worker-2\0\nf6\0tREG\0D0x10\0i7\0n/a/worker/.cargo-lock\0\np12\0\nf6\0tREG\0D0x10\0i8\0n/a/모모/src/file\0\n";
    let held = |root: &str| parse(listing.as_bytes(), 11, &[6], &[Path::new(root)]).unwrap();
    assert!(held("/a/worker").is_empty());
    assert!(held("/a/모모").contains(&[0, 16, 0, 8]));
    assert_eq!(held("/a").len(), 2);
}
