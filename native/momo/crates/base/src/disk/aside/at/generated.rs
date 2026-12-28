//! Momo's published snapshots and native executables, including after
//! the cache directory has moved away from the checkout.

use super::{
    AtFlags, FILE, FOLDER, FileType, Id, Mode, OwnedFd, Scope, Stamp, Stat, SystemTime, contents,
    entries, fstat, io, openat, other, statat, written,
};
use std::fs::File;
use std::io::Read;

const TAG: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55\n# A copy of out/ for one Playwright run (scripts/out-snapshot.ts).\n";

fn live(scope: &Scope) -> io::Result<()> {
    if scope.cancelled() {
        return Err(other("cancelled"));
    }
    Ok(())
}

fn unchanged(a: &Stat, b: &Stat) -> bool {
    Id::of(a) == Id::of(b)
        && a.st_size == b.st_size
        && a.st_nlink == b.st_nlink
        && (a.st_ctime, a.st_ctime_nsec) == (b.st_ctime, b.st_ctime_nsec)
        && written(a) == written(b)
}

/// Directory entries are the only names opened. A manifest supplies lookup
/// keys, never a path to follow. A concurrent writer or an alias vetoes it.
fn regular(
    dir: &OwnedFd,
    name: &str,
    check: impl FnOnce(&mut File, &Stat) -> io::Result<bool>,
) -> io::Result<bool> {
    let stat = statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile || stat.st_nlink != 1 {
        return Ok(false);
    }
    let mut file = File::from(openat(dir, name, FILE, Mode::empty())?);
    Ok(unchanged(&stat, &fstat(&file)?)
        && file.try_lock().is_ok()
        && check(&mut file, &stat)?
        && unchanged(&stat, &statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)?))
}

fn before(stat: &Stat, published: &Stat) -> bool {
    written(stat)
        .zip(written(published))
        .is_some_and(|(a, b)| a <= b)
        && (stat.st_ctime, stat.st_ctime_nsec) <= (published.st_ctime, published.st_ctime_nsec)
}

fn millis(stat: &Stat) -> Option<f64> {
    let t = written(stat)?.duration_since(SystemTime::UNIX_EPOCH).ok()?;
    Some(t.as_secs() as f64 * 1000.0 + f64::from(t.subsec_nanos()) / 1_000_000.0)
}

/// scripts/out-snapshot.ts clones out/ and writes the tag last. A clone may
/// have the source mtime or a later copy time. A backdated edit still changes
/// ctime. Only the zero-byte heartbeat is touched after publication.
fn snapshot_files(
    dir: &OwnedFd,
    prefix: &str,
    stamp: &mut Stamp,
    tag: &Stat,
    scope: &Scope,
) -> io::Result<bool> {
    let files = entries(dir)?;
    let root = prefix == "out";
    if files.is_empty() || prefix.matches('/').count() > 64 {
        return Ok(false);
    }
    let mut markers = 0;
    for item in files {
        live(scope)?;
        let Some(name) = item.os().to_str() else {
            return Ok(false);
        };
        let path = format!("{prefix}/{name}");
        if item.kind == FileType::Directory {
            let child = openat(dir, name, FOLDER, Mode::empty())?;
            if !before(&fstat(&child)?, tag) || !snapshot_files(&child, &path, stamp, tag, scope)? {
                return Ok(false);
            }
        } else if !regular(dir, name, |_, stat| {
            if root && matches!(name, ".used" | "CACHEDIR.TAG" | ".build-stamp.json") {
                markers += 1;
                return Ok(match name {
                    ".used" => {
                        stat.st_size == 0
                            && millis(stat)
                                .zip(millis(tag))
                                .is_some_and(|(used, made)| used + 1.0 >= made)
                    }
                    "CACHEDIR.TAG" => {
                        unchanged(tag, stat) && contents(dir, name).as_deref() == Some(TAG)
                    }
                    _ => before(stat, tag),
                });
            }
            let Some(signature) = stamp.out.remove(&path) else {
                return Ok(false);
            };
            let Some((size, time)) = signature.split_once(':') else {
                return Ok(false);
            };
            Ok(before(stat, tag)
                && size.parse::<i64>() == Ok(stat.st_size)
                && time
                    .parse::<f64>()
                    .ok()
                    .zip(millis(stat))
                    .is_some_and(|(source, copied)| source > 0.0 && source <= copied + 0.001))
        })? {
            return Ok(false);
        }
    }
    Ok(!root || markers == 3 && stamp.out.is_empty())
}

fn snapshot(dir: &OwnedFd, name: &str, scope: &Scope) -> io::Result<bool> {
    let Some(prefix) = name
        .strip_prefix("out-")
        .filter(|prefix| prefix.len() == 12)
    else {
        return Ok(false);
    };
    let Ok(tag) = statat(dir, "CACHEDIR.TAG", AtFlags::SYMLINK_NOFOLLOW) else {
        return Ok(false);
    };
    let Some(mut stamp) = Stamp::read(dir) else {
        return Ok(false);
    };
    if !digest(&stamp.hash) || !stamp.hash.starts_with(prefix) {
        return Ok(false);
    }
    snapshot_files(dir, "out", &mut stamp, &tag, scope)
}

/// scripts/build-native.ts publishes both executable files before replacing
/// the record. A record copied from another checkout can predate both files.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Build {
    binaries: Binaries,
    source_sha256: String,
    platform: String,
    arch: String,
    rustc: String,
    built_at: String,
    #[serde(rename = "buildSeconds")]
    _seconds: u64,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
struct Binaries {
    momo: String,
    momo_core: String,
}

fn digest(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn executable(
    file: &mut File,
    stat: &Stat,
    cpu: u32,
    expected: &str,
    scope: &Scope,
) -> io::Result<bool> {
    use sha2::{Digest, Sha256};

    // A thin little-endian mach_header_64 of type MH_EXECUTE, with room
    // for every declared load command. Never load or execute the image.
    let mut header = [0_u8; 32];
    if stat.st_mode & 0o7777 != 0o755 || stat.st_size < 32 || !digest(expected) {
        return Ok(false);
    }
    file.read_exact(&mut header)?;
    let word = |at: usize| u32::from_le_bytes(header[at..at + 4].try_into().unwrap());
    if word(0) != 0xfeedfacf
        || word(4) != cpu
        || word(12) != 2
        || word(16) == 0
        || word(16) > word(20) / 8
        || i64::from(word(20)) > stat.st_size - 32
    {
        return Ok(false);
    }
    let mut hash = Sha256::new();
    hash.update(header);
    let mut buffer = vec![0; 64 * 1024];
    let mut remaining = stat.st_size - 32;
    while remaining > 0 {
        live(scope)?;
        let n = file.read(&mut buffer)?;
        if n == 0 {
            return Ok(false);
        }
        hash.update(&buffer[..n]);
        remaining -= n as i64;
    }
    Ok(remaining == 0 && crate::hex(&hash.finalize()) == expected)
}

fn native(dir: &OwnedFd, target: &str, scope: &Scope) -> io::Result<bool> {
    const RECORD: &str = "momo.build.json";
    let cpu = match target {
        "darwin-arm64" => 0x0100000c,
        "darwin-x64" => 0x01000007,
        _ => return Ok(false),
    };
    let files = entries(dir)?;
    if files.len() != 3
        || ![RECORD, "momo", "momo-core"].iter().all(|name| {
            files
                .iter()
                .any(|f| f.os() == *name && f.kind == FileType::RegularFile)
        })
    {
        return Ok(false);
    }
    regular(dir, RECORD, |_, published| {
        let Some(build) =
            contents(dir, RECORD).and_then(|bytes| serde_json::from_slice::<Build>(&bytes).ok())
        else {
            return Ok(false);
        };
        if build.platform != "darwin"
            || target.strip_prefix("darwin-") != Some(build.arch.as_str())
            || !digest(&build.source_sha256)
            || !build.rustc.strip_prefix("rustc ").is_some_and(|v| {
                v.starts_with(|c: char| c.is_ascii_digit()) && !v.contains(['\r', '\n'])
            })
            || build.built_at.len() != 24
            || build.built_at.as_bytes()[4] != b'-'
            || !crate::clock::parse_iso(&build.built_at)
                .zip(millis(published))
                .is_some_and(|(built, staged)| {
                    built > 0.0
                        && built <= staged + 1.0
                        && crate::clock::iso(built.round() as u64) == build.built_at
                })
        {
            return Ok(false);
        }
        for (name, sha) in [
            ("momo", &build.binaries.momo),
            ("momo-core", &build.binaries.momo_core),
        ] {
            if !regular(dir, name, |file, stat| {
                Ok(before(stat, published) && executable(file, stat, cpu, sha, scope)?)
            })? {
                return Ok(false);
            }
        }
        Ok(true)
    })
}

pub(super) fn verified(dir: &OwnedFd, entry: &str, scope: &Scope) -> io::Result<bool> {
    live(scope)?;
    let items = entries(dir)?;
    if items.is_empty() {
        return Ok(false);
    }
    for item in items {
        live(scope)?;
        let Some(name) = item.os().to_str() else {
            return Ok(false);
        };
        if item.kind != FileType::Directory {
            return Ok(false);
        }
        let child = openat(dir, name, FOLDER, Mode::empty())?;
        let valid = match entry {
            ".cache/out-snapshots" => snapshot(&child, name, scope)?,
            ".cache/momo-bin" => native(&child, name, scope)?,
            _ => false,
        };
        if !valid {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(test)]
pub(in crate::disk) mod tests {
    use super::*;
    use serde_json::json;
    use std::fs::{self, File};
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    fn accepts(root: &Path, entry: &str) -> bool {
        let dir = File::open(root).unwrap().into();
        verified(&dir, entry, &Scope::detached()).unwrap()
    }

    pub(in crate::disk) fn snapshot(root: &Path) -> std::path::PathBuf {
        let path = root.join("out-0123456789ab");
        fs::create_dir_all(path.join("renderer/assets")).unwrap();
        fs::write(path.join("renderer/index.html"), "index").unwrap();
        fs::write(path.join("renderer/assets/app.js"), "bundle").unwrap();
        let stamp = json!({
            "hash": "0123456789abcdef".repeat(4),
            "out": {
                "out/renderer/index.html": "5:1700000000000.125",
                "out/renderer/assets/app.js": "6:1700000000001"
            }
        });
        fs::write(path.join(".build-stamp.json"), stamp.to_string()).unwrap();
        fs::write(
            path.join("CACHEDIR.TAG"),
            "Signature: 8a477f597d28d172789f06886806bc55\n# A copy of out/ for one Playwright run (scripts/out-snapshot.ts).\n",
        ).unwrap();
        fs::write(path.join(".used"), "").unwrap();
        path
    }

    #[test]
    fn a_snapshot_can_have_copy_times_but_only_its_stamped_output() {
        let cache = tempfile::tempdir().unwrap();
        let path = snapshot(cache.path());
        let accepted = || accepts(cache.path(), ".cache/out-snapshots");
        assert!(accepted());
        fs::write(path.join("renderer/assets/notes.txt"), "private").unwrap();
        assert!(!accepted());
        fs::remove_file(path.join("renderer/assets/notes.txt")).unwrap();
        fs::remove_file(path.join("renderer/index.html")).unwrap();
        assert!(!accepted());
    }

    #[test]
    fn a_partial_publication_or_later_edit_keeps_the_snapshot() {
        use std::os::unix::fs::symlink;
        use std::time::Duration;

        for change in [
            "name",
            "extra",
            "tag",
            "heartbeat",
            "write",
            "link",
            "alias",
            "lock",
        ] {
            let cache = tempfile::tempdir().unwrap();
            let path = snapshot(cache.path());
            let app = path.join("renderer/assets/app.js");
            let file = File::open(&app).unwrap();
            match change {
                "name" => fs::rename(&path, cache.path().join("out-cccccccccccc")).unwrap(),
                "extra" => fs::create_dir(cache.path().join("unfinished")).unwrap(),
                "tag" => fs::write(path.join("CACHEDIR.TAG"), "Signature: wrong\n").unwrap(),
                "heartbeat" => fs::write(path.join(".used"), "private").unwrap(),
                "write" => {
                    fs::write(&app, "edited").unwrap();
                    let tag = fs::metadata(path.join("CACHEDIR.TAG")).unwrap();
                    file.set_modified(tag.modified().unwrap() + Duration::from_secs(1))
                        .unwrap();
                }
                "link" => {
                    fs::remove_file(&app).unwrap();
                    symlink("../index.html", &app).unwrap();
                }
                "alias" => fs::hard_link(app, path.join("copy")).unwrap(),
                "lock" => file.try_lock().unwrap(),
                _ => unreachable!(),
            }
            assert!(!accepts(cache.path(), ".cache/out-snapshots"), "{change}");
        }
    }

    pub(in crate::disk) fn staged(root: &Path) -> std::path::PathBuf {
        let dir = root.join("darwin-arm64");
        fs::create_dir_all(&dir).unwrap();
        let mut hashes = json!({});
        for name in ["momo", "momo-core"] {
            // A synthetic 64-bit ARM Mach-O header and one load command.
            let mut image = vec![0; 40];
            image[..8].copy_from_slice(b"\xcf\xfa\xed\xfe\x0c\0\0\x01");
            image[12] = 2;
            image[16] = 1;
            image[20] = 8;
            image[36] = 8;
            image.extend_from_slice(name.as_bytes());
            let file = dir.join(name);
            fs::write(&file, &image).unwrap();
            fs::set_permissions(file, fs::Permissions::from_mode(0o755)).unwrap();
            hashes[name] = json!(crate::sha256_hex(&image));
        }
        let record = json!({
            "binaries": hashes, "sourceSha256": "d".repeat(64), "platform": "darwin",
            "arch": "arm64", "rustc": "rustc 1.95.0 (a12345678 2026-03-01)",
            "builtAt": "2025-01-01T00:00:00.000Z", "buildSeconds": 123
        });
        fs::write(dir.join("momo.build.json"), record.to_string()).unwrap();
        dir
    }

    #[test]
    fn both_staged_binaries_must_match_the_build_record() {
        let cache = tempfile::tempdir().unwrap();
        let dir = staged(cache.path());
        let accepted = || accepts(cache.path(), ".cache/momo-bin");
        assert!(accepted());
        let locked = File::open(dir.join("momo-core")).unwrap();
        locked.try_lock_shared().unwrap();
        assert!(!accepted());
        drop(locked);
        assert!(accepted());
        let binary = dir.join("momo");
        let mut changed = fs::read(&binary).unwrap();
        *changed.last_mut().unwrap() ^= 1;
        fs::write(binary, changed).unwrap();
        // Keep the record newer than the modified binary, isolating the digest check.
        let manifest = dir.join("momo.build.json");
        fs::write(&manifest, fs::read(&manifest).unwrap()).unwrap();
        assert!(!accepted());
    }

    #[test]
    fn a_digest_alone_cannot_identify_the_native_build() {
        for change in ["header", "arch", "source", "unknown", "incomplete", "extra"] {
            let cache = tempfile::tempdir().unwrap();
            let dir = staged(cache.path());
            let manifest = dir.join("momo.build.json");
            let mut record: serde_json::Value =
                serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
            match change {
                "header" => {
                    let wrong = [b'x'; 64];
                    fs::write(dir.join("momo-core"), wrong).unwrap();
                    record["binaries"]["momo-core"] = json!(crate::sha256_hex(&wrong));
                }
                "arch" => record["arch"] = json!("x64"),
                "source" => record["sourceSha256"] = json!("invalid"),
                "unknown" => record["binaries"]["another"] = json!("a".repeat(64)),
                "incomplete" => fs::remove_file(dir.join("momo-core")).unwrap(),
                "extra" => fs::write(dir.join("notes"), "private").unwrap(),
                _ => unreachable!(),
            }
            fs::write(&manifest, record.to_string()).unwrap();
            assert!(!accepts(cache.path(), ".cache/momo-bin"), "{change}");
        }
    }
}
