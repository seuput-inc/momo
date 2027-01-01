//! One macOS open-file inventory for both the CLI and desktop disk care.
//! Include working directories. A descriptor without an identity makes the
//! listing unusable even when a different descriptor had a readable path.
use std::{collections::HashSet, os::fd::RawFd, path::Path, process::Command};

/// Device and inode, each as high and low words for lossless JSON records.
pub type RootId = [u32; 4];

pub(crate) fn identity(device: u64, inode: u64) -> RootId {
    [
        (device >> 32) as u32,
        device as u32,
        (inode >> 32) as u32,
        inode as u32,
    ]
}

pub fn files(exempt: &[RawFd]) -> Result<HashSet<RootId>, &'static str> {
    inventory(std::process::id(), exempt, None, || listing("-F0pftiD"))
}

pub fn named_listing() -> Option<Vec<u8>> {
    listing("-F0pftiDn")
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

pub fn inventory(
    own: u32,
    exempt: &[RawFd],
    include: Option<&dyn Fn(&Path) -> bool>,
    mut read: impl FnMut() -> Option<Vec<u8>>,
) -> Result<HashSet<RootId>, &'static str> {
    // A descriptor can close while lsof is listing it, leaving just its
    // number. Require one complete snapshot. Never combine partial results
    // or retry a known reader or a failed command.
    for _ in 0..3 {
        let listing = read().ok_or("process_check_failed")?;
        if let Some(held) = parse(&listing, own, exempt, include) {
            return Ok(held);
        }
    }
    Err("process_check_failed")
}

fn parse(
    output: &[u8],
    own: u32,
    exempt: &[RawFd],
    include: Option<&dyn Fn(&Path) -> bool>,
) -> Option<HashSet<RootId>> {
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
        if let Some(include) = include {
            let path = Path::new(fields.next()?.strip_prefix('n')?);
            if !path.is_absolute() {
                return None;
            }
            if !include(path) {
                continue;
            }
        }
        held.insert(identity(device, inode));
    }
    seen.then_some(held)
}

#[test]
fn a_disappearing_descriptor_needs_a_fresh_complete_inventory() {
    let partial = b"p11\0\nfcwd\0tDIR\0D0x10\0i5\0\nf6\0\n".to_vec();
    let fresh = b"p11\0\nfcwd\0tDIR\0D0x10\0i5\0\np12\0\nf6\0tREG\0D0x10\0i8\0\n".to_vec();
    let mut snapshots = [partial.clone(), fresh.clone()].into_iter();
    let held = inventory(11, &[6], None, || snapshots.next()).unwrap();
    assert!(held.contains(&[0, 16, 0, 8]));

    let mut reads = 0;
    assert!(
        inventory(11, &[], None, || {
            reads += 1;
            assert!(reads <= 3);
            Some(partial.clone())
        })
        .is_err()
    );
    let mut broken = [None, Some(fresh)].into_iter();
    assert!(inventory(11, &[], None, || broken.next().unwrap()).is_err());
}

#[test]
fn only_known_own_descriptors_are_exempt_and_partial_listings_are_unsafe() {
    let sample =
        b"p11\0\nfcwd\0tDIR\0D0x10\0i5\0\nf6\0tREG\0D0x10\0i7\0\np12\0\nf6\0tREG\0D0x10\0i8\0\n";
    let held = parse(sample, 11, &[6], None).unwrap();
    assert!(held.contains(&[0, 16, 0, 5]));
    assert!(!held.contains(&[0, 16, 0, 7]));
    assert!(held.contains(&[0, 16, 0, 8]));
    assert!(parse(sample, 13, &[], None).is_none());
    assert!(parse(&sample[..sample.len() - 3], 11, &[], None).is_none());
    assert!(parse(b"p11\0\nf1\0tREG\0D0x10\0\n", 11, &[], None).is_none());
}
