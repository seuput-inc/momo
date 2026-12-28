//! Gives a fresh worktree the third-party part of another checkout's cargo `target/`, as copy-on-write clones, so its
//! first build compiles the repository's own crates only.
//!
//! Measured on this repository (cargo 1.100, APFS, one build job): 904 MB in 5,431 entries cloned in about 65 ms and
//! took no disk; the worktree's first `cargo check --workspace` went from 174 s to 47 s.
//!
//! - **Which folder**: beside each tracked `Cargo.toml`, a `target/` of the main checkout or of a linked worktree on
//!   the worktree's own volume (a clone cannot leave its volume, and the main checkout may be on another one). Per
//!   profile the first free one wins: the same `Cargo.lock` first, then the one built last. Another `Cargo.lock` is
//!   still worth taking: a package's version and source are in its unit's hash, so cargo reuses the packages both
//!   lock and builds the others. No link is followed below the checkout: it may lead into another project.
//! - **What**: a profile's `build`, `deps` and `.fingerprint`, without the units of any package this repository
//!   holds. Those are judged by file times, which a checkout made before the other's build ended would pass with
//!   another branch's code in it, and their tests hold the other checkout's path (`CARGO_BIN_EXE_*`,
//!   `CARGO_MANIFEST_DIR`). A registry or git package is judged by its version, features, profile and compiler, so
//!   cargo itself drops what does not fit. `incremental/` stays: it is most of an old `target/` and would keep its
//!   blocks on disk after the other checkout cleaned it.
//! - **A build under way there**: cargo holds one of the profile's `.cargo*lock` files (1.100's check holds
//!   `.cargo-build-lock` and leaves `.cargo-lock` free). Every one is taken shared without waiting, or that `target/` is passed
//!   over; held through the clone, they keep a build from starting in the middle. No lock file is cloned.
//! - **Whole or not at all**: a profile is cloned under a name cargo does not read and renamed into place. A profile
//!   cargo made meanwhile stays, and a failure or `BUDGET` removes the unfinished one.
//!
//! Nothing here fails a worktree: no clone (Windows, another volume, a file system without clones, no build to take)
//! means the build a worktree always had.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use serde::Serialize;

use super::orphans::worktree_list;
use super::read::blocking;
use super::run::Git;

/// How long the clones may hold the worktree's creation. A clone is one call per package, so this ends an unusually
/// slow disk, not an ordinary one.
const BUDGET: Duration = Duration::from_secs(3);
/// What cargo reads to reuse a unit, in both its layouts: all of it under `build/<package>/<hash>`, or spread over the
/// three. The files beside them are links to these.
const UNITS: [&str; 3] = ["build", "deps", ".fingerprint"];
const TAG: &str = "CACHEDIR.TAG";
/// The end of a profile's name until it is whole.
const PARTIAL: &str = ".momo-partial";

/// What a worktree got: each profile folder, relative to the worktree, and the checkout it came from.
#[derive(Serialize, Debug, PartialEq)]
pub struct Cloned {
    pub profile: String,
    pub from: String,
}

/// Clones what the worktree at `tree` can reuse. Empty when there is nothing to take, never an error.
pub async fn clone_into(git: &Git, tree: &str) -> Vec<Cloned> {
    if cfg!(windows) {
        return Vec::new();
    }
    clone_with(git, tree, Instant::now() + BUDGET, clone_tree).await
}

/// `clone_into` with its deadline and the way a file or folder is cloned.
async fn clone_with(git: &Git, tree: &str, deadline: Instant, clone: Cloner) -> Vec<Cloned> {
    let Ok(listed) = git
        .text(tree, &["ls-files", "-z", "--", "*Cargo.toml"])
        .await
    else {
        return Vec::new();
    };
    let manifests: Vec<String> = listed
        .split('\0')
        .filter(|path| Path::new(path).file_name() == Some(OsStr::new("Cargo.toml")))
        .map(str::to_owned)
        .collect();
    if manifests.is_empty() {
        return Vec::new();
    }
    let Ok(listed) = git
        .text(tree, &["worktree", "list", "--porcelain", "-z"])
        .await
    else {
        return Vec::new();
    };
    let checkouts: Vec<PathBuf> = worktree_list(&listed)
        .into_iter()
        .map(|entry| PathBuf::from(entry.path))
        .collect();
    let at = PathBuf::from(tree);
    let Ok(Some(wanted)) = blocking(move || wanted(&at, &manifests, &checkouts)).await else {
        return Vec::new();
    };
    let mut cloned = Vec::new();
    for folder in wanted.folders {
        // Only where git will not show it. `check-ignore` reads a `target/` pattern by the slash: nothing is there yet.
        let ignored = format!("{}/", folder.target);
        if !git
            .raw(tree, &["check-ignore", "-q", "--", &ignored])
            .await
            .is_ok_and(|answer| answer.code == 0)
        {
            continue;
        }
        let (tree, own) = (PathBuf::from(tree), wanted.own.clone());
        let made = blocking(move || folder.clone_profiles(&tree, &own, deadline, clone)).await;
        cloned.extend(made.unwrap_or_default());
    }
    cloned
}

struct Wanted {
    /// The packages this repository holds.
    own: BTreeSet<String>,
    folders: Vec<Folder>,
}

/// One `target/` to fill (relative to the worktree) and where from.
struct Folder {
    target: String,
    profiles: Vec<Profile>,
}

/// `debug`, `release` or `<triple>/debug`, and the checkouts holding one, best first.
struct Profile {
    name: String,
    sources: Vec<PathBuf>,
}

/// The `target/` folders worth cloning; none when a manifest's package cannot be told (its units could not be left
/// out).
fn wanted(tree: &Path, manifests: &[String], checkouts: &[PathBuf]) -> Option<Wanted> {
    let real = fs::canonicalize(tree).ok()?;
    let others: Vec<&PathBuf> = checkouts
        .iter()
        .filter(|checkout| {
            fs::canonicalize(checkout)
                .is_ok_and(|other| other != real && same_volume(&other, &real))
        })
        .collect();
    let mut own = BTreeSet::new();
    let mut folders = Vec::new();
    for manifest in manifests {
        // A sparse checkout lists files it does not hold.
        let Ok(text) = fs::read_to_string(tree.join(manifest)) else {
            continue;
        };
        own.extend(package_of(&text)?);
        let dir = manifest.strip_suffix("Cargo.toml")?;
        let target = format!("{dir}target");
        if fs::symlink_metadata(tree.join(&target)).is_ok() {
            continue;
        }
        let lock = fs::read(tree.join(dir).join("Cargo.lock")).ok();
        let mut found: Vec<(String, bool, SystemTime, PathBuf)> = Vec::new();
        for checkout in &others {
            let from = checkout.join(&target);
            // A link, at `target` or on the way to it, may lead to another project or to a folder many projects share.
            // The tag says it is cargo's, and comes along: disk care gives back only a build folder it can tell.
            if !holds_folder(checkout, &target)
                || !same_volume(&from, &real)
                || !from.join(TAG).is_file()
            {
                continue;
            }
            let same =
                lock.is_some() && fs::read(checkout.join(dir).join("Cargo.lock")).ok() == lock;
            for (name, built) in profiles(&from) {
                found.push((name, !same, built, (*checkout).clone()));
            }
        }
        found.sort_by(|a, b| (&a.0, a.1).cmp(&(&b.0, b.1)).then(b.2.cmp(&a.2)));
        let mut profiles: Vec<Profile> = Vec::new();
        for (name, _, _, source) in found {
            match profiles.last_mut().filter(|last| last.name == name) {
                Some(last) => last.sources.push(source),
                None => profiles.push(Profile {
                    name,
                    sources: vec![source],
                }),
            }
        }
        if !profiles.is_empty() {
            folders.push(Folder { target, profiles });
        }
    }
    Some(Wanted { own, folders })
}

/// The package a manifest names: `Some(None)` for a workspace's own manifest, `None` when it has a package whose name
/// this does not read.
fn package_of(manifest: &str) -> Option<Option<String>> {
    let mut section = "";
    let mut package = false;
    for line in manifest.lines().map(str::trim) {
        if line.starts_with('[') {
            section = line.split('#').next().unwrap_or(line).trim_end();
            package |= section == "[package]";
        } else if section == "[package]"
            && let Some((key, value)) = line.split_once('=')
            && key.trim() == "name"
        {
            let value = value.trim();
            let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
            return Some(Some(value[1..].split(quote).next()?.to_owned()));
        } else if section.is_empty() && line.starts_with("package") {
            // `package.name = …` or `package = { … }`.
            return None;
        }
    }
    (!package).then_some(None)
}

fn is_folder(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir())
}

/// Whether `root` itself holds the folder at `relative`: no part of the way below `root` is a link.
fn holds_folder(root: &Path, relative: &str) -> bool {
    let mut at = root.to_owned();
    Path::new(relative).components().all(|part| {
        at.push(part);
        is_folder(&at)
    })
}

#[cfg(unix)]
fn same_volume(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (fs::metadata(a), fs::metadata(b)) {
        (Ok(a), Ok(b)) => a.dev() == b.dev(),
        _ => false,
    }
}

#[cfg(not(unix))]
fn same_volume(_: &Path, _: &Path) -> bool {
    false
}

fn names(folder: &Path) -> Vec<String> {
    fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect()
}

/// Cargo uses several different locks, including a separate one during `cargo check`.
pub(crate) fn profile_lock(name: &str) -> bool {
    name.starts_with(".cargo") && name.ends_with("lock")
}

/// A profile's lock files, of every name cargo has given them.
fn locks(profile: &Path) -> Vec<PathBuf> {
    names(profile)
        .into_iter()
        .filter(|name| profile_lock(name))
        .map(|name| profile.join(name))
        .collect()
}

/// The profiles of a `target/` and when each last got a unit; a folder without a lock file is not cargo's, or one
/// being removed.
fn profiles(target: &Path) -> Vec<(String, SystemTime)> {
    let mut found = Vec::new();
    let mut add = |name: String| {
        let folder = target.join(&name);
        if !is_folder(&folder) {
            return;
        }
        let built = UNITS
            .iter()
            .filter_map(|unit| fs::metadata(folder.join(unit)).ok()?.modified().ok())
            .max();
        if let Some(built) = built.filter(|_| !locks(&folder).is_empty()) {
            found.push((name, built));
        }
    };
    for name in names(target) {
        let folder = target.join(&name);
        if name.starts_with('.') || !is_folder(&folder) {
            continue;
        }
        // `--target <triple>` puts the profiles one folder down, beside a tag of their own.
        if folder.join(TAG).is_file() {
            for profile in names(&folder) {
                add(format!("{name}/{profile}"));
            }
        } else {
            add(name);
        }
    }
    found
}

/// Whether a unit folder (`<package>` or `<package>-<hash>`) is one of `own`.
fn is_own(name: &str, own: &BTreeSet<String>) -> bool {
    own.contains(name)
        || name
            .rsplit_once('-')
            .is_some_and(|(package, _)| own.contains(package))
}

type Cloner = fn(&Path, &Path) -> io::Result<()>;

impl Folder {
    fn clone_profiles(
        &self,
        tree: &Path,
        own: &BTreeSet<String>,
        deadline: Instant,
        clone: Cloner,
    ) -> Vec<Cloned> {
        let to = tree.join(&self.target);
        // Made here or not at all: a build that started meanwhile has its own.
        if fs::create_dir(&to).is_err() {
            return Vec::new();
        }
        let mut cloned = Vec::new();
        for profile in &self.profiles {
            for checkout in &profile.sources {
                let from = checkout.join(&self.target);
                let Some(_held) = hold(&from.join(&profile.name)) else {
                    continue;
                };
                if clone_profile(&from, &to, &profile.name, own, deadline, clone).is_ok() {
                    cloned.push(Cloned {
                        profile: format!("{}/{}", self.target, profile.name),
                        from: checkout.to_string_lossy().into_owned(),
                    });
                }
                // Another checkout on this volume would fail the same way.
                break;
            }
        }
        // Only what this made: with anything of cargo's beside it, the tag stays too.
        if names(&to).iter().all(|name| name == TAG) {
            let _ = fs::remove_dir_all(&to);
        }
        cloned
    }
}

/// A profile lock held until the clone (shared) or cache removal (exclusive) has finished.
pub(crate) struct Held(File);

#[cfg(unix)]
impl Held {
    #[cfg(target_os = "macos")]
    pub(crate) fn raw_fd(&self) -> std::os::fd::RawFd {
        std::os::fd::AsRawFd::as_raw_fd(&self.0)
    }

    pub(crate) fn exclusive(file: File) -> io::Result<Self> {
        file.try_lock()?;
        Ok(Self(file))
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        // A child another thread is starting has a copy of the descriptor until its exec: closing ours alone would
        // leave the lock held that long, and a build there waiting for it.
        let _ = self.0.unlock();
    }
}

/// Every lock of a profile, shared and without waiting; none when a build has one.
fn hold(profile: &Path) -> Option<Vec<Held>> {
    let held: Vec<Held> = locks(profile)
        .iter()
        .map(|lock| {
            let file = File::open(lock).ok()?;
            file.try_lock_shared().ok()?;
            Some(Held(file))
        })
        .collect::<Option<_>>()?;
    (!held.is_empty()).then_some(held)
}

fn clone_profile(
    from: &Path,
    to: &Path,
    name: &str,
    own: &BTreeSet<String>,
    deadline: Instant,
    clone: Cloner,
) -> io::Result<()> {
    // cargo writes a tag only into a folder it makes itself. With `--target` the triple's folder has one too.
    let mut tagged = vec![PathBuf::new()];
    tagged.extend(Path::new(name).parent().map(Path::to_owned));
    for folder in tagged {
        let (tag, made) = (from.join(&folder).join(TAG), to.join(&folder).join(TAG));
        fs::create_dir_all(to.join(&folder))?;
        if tag.is_file() && !made.exists() {
            clone(&tag, &made)?;
        }
    }
    let place = to.join(name);
    let partial = to.join(format!("{name}{PARTIAL}"));
    let result = clone_units(&from.join(name), &partial, own, deadline, clone)
        // Fails when cargo has put a file in a profile of its own by now, and takes the place of an empty folder.
        .and_then(|()| fs::rename(&partial, &place));
    if result.is_err() {
        let _ = fs::remove_dir_all(&partial);
    }
    result
}

fn clone_units(
    from: &Path,
    to: &Path,
    own: &BTreeSet<String>,
    deadline: Instant,
    clone: Cloner,
) -> io::Result<()> {
    fs::create_dir(to)?;
    for kind in UNITS {
        let (units, made) = (from.join(kind), to.join(kind));
        if !is_folder(&units) {
            continue;
        }
        // One flat folder of files: without its fingerprint, an own crate's file there is written again.
        if kind == "deps" {
            in_time(deadline)?;
            clone(&units, &made)?;
            continue;
        }
        fs::create_dir(&made)?;
        for unit in fs::read_dir(&units)? {
            let unit = unit?;
            let name = unit.file_name();
            // cargo makes no link here, and `clonefile` would take what one leads to.
            if is_own(&name.to_string_lossy(), own) || unit.file_type()?.is_symlink() {
                continue;
            }
            in_time(deadline)?;
            clone(&unit.path(), &made.join(&name))?;
        }
    }
    Ok(())
}

fn in_time(deadline: Instant) -> io::Result<()> {
    if Instant::now() < deadline {
        Ok(())
    } else {
        Err(io::ErrorKind::TimedOut.into())
    }
}

/// A clone of a file or a whole folder, with the file times cargo compares.
#[cfg(target_os = "macos")]
fn clone_tree(from: &Path, to: &Path) -> io::Result<()> {
    // One call takes a folder with all it holds, about seven times as fast as a call per file.
    crate::sys::clone_file(from, to)
}

/// A clone of a file or a whole folder, with the file times cargo compares (`FICLONE` takes one file and no times).
#[cfg(target_os = "linux")]
fn clone_tree(from: &Path, to: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(from)?;
    if meta.is_symlink() {
        return std::os::unix::fs::symlink(fs::read_link(from)?, to);
    }
    if !meta.is_dir() {
        crate::sys::clone_file(from, to)?;
        // The descriptor needs no write access to set the times of a file this user owns.
        return File::open(to)?.set_modified(meta.modified()?);
    }
    fs::create_dir(to)?;
    for entry in fs::read_dir(from)? {
        let name = entry?.file_name();
        clone_tree(&from.join(&name), &to.join(&name))?;
    }
    Ok(())
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn clone_tree(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::git::run::test_support::git;
    use crate::git::scm::test_support::{repo_at, sh};

    /// A repository with one crate, `app`, and worktrees beside it.
    struct World(PathBuf);

    impl World {
        fn new(name: &str) -> World {
            let base = std::env::temp_dir()
                .join(format!("momo-build-cache-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&base);
            fs::create_dir_all(&base).unwrap();
            let world = World(fs::canonicalize(base).unwrap());
            let repo = world.at("repo");
            repo_at(&repo);
            write(
                &repo.join("native/Cargo.toml"),
                "[workspace]\n[package]\nname = \"app\"\n",
            );
            write(&repo.join("native/Cargo.lock"), "one");
            write(&repo.join(".gitignore"), "target/\n");
            sh(&repo, &["add", "-A"]);
            sh(&repo, &["commit", "-qm", "crate"]);
            world
        }

        fn at(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }

        fn worktree(&self, name: &str) -> PathBuf {
            let at = self.at(name);
            sh(
                &self.at("repo"),
                &["worktree", "add", "-q", "-b", name, at.to_str().unwrap()],
            );
            at
        }

        async fn clone(&self, tree: &Path, clone: Cloner) -> Vec<Cloned> {
            let deadline = Instant::now() + Duration::from_secs(60);
            clone_with(&git(), tree.to_str().unwrap(), deadline, clone).await
        }
    }

    impl Drop for World {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    /// A stand-in for a volume that clones, so the rules are tested on every file system.
    fn plain(from: &Path, to: &Path) -> io::Result<()> {
        if !from.is_dir() {
            return fs::copy(from, to).map(drop);
        }
        fs::create_dir(to)?;
        for name in names(from) {
            plain(&from.join(&name), &to.join(&name))?;
        }
        Ok(())
    }

    /// A finished build in `checkout`, in both of cargo's layouts; `mark` tells whose it is.
    fn build(checkout: &Path, profile: &str, mark: &str) {
        let target = checkout.join("native/target");
        write(
            &target.join(TAG),
            "Signature: 8a477f597d28d172789f06886806bc55\n",
        );
        let profile = target.join(profile);
        for (file, text) in [
            (".cargo-lock", ""),
            (".cargo-build-lock", ""),
            ("app", "own program"),
            ("incremental/app-1/s", "session"),
            ("build/serde/0a/out/libserde.rlib", mark),
            ("build/app/0b/out/app", "own test"),
            ("build/ring-0c/output", mark),
            ("build/app-0d/output", "own"),
            (".fingerprint/serde-0a/lib-serde", mark),
            (".fingerprint/app-0b/lib-app", "own"),
            ("deps/libserde-0a.rlib", mark),
        ] {
            write(&profile.join(file), text);
        }
    }

    fn files(under: &Path) -> Vec<String> {
        let mut found = Vec::new();
        let mut pending = vec![under.to_owned()];
        while let Some(folder) = pending.pop() {
            for name in names(&folder) {
                let path = folder.join(name);
                if path.is_dir() {
                    pending.push(path);
                } else {
                    let relative = path.strip_prefix(under).unwrap();
                    found.push(relative.to_string_lossy().into_owned());
                }
            }
        }
        found.sort();
        found
    }

    const TAKEN: [&str; 4] = [
        ".fingerprint/serde-0a/lib-serde",
        "build/ring-0c/output",
        "build/serde/0a/out/libserde.rlib",
        "deps/libserde-0a.rlib",
    ];

    #[tokio::test(flavor = "multi_thread")]
    async fn takes_the_dependencies_and_never_the_repository_s_own_crates_or_a_lock() {
        let world = World::new("taken");
        let sibling = world.worktree("sibling");
        build(&sibling, "debug", "sibling");
        build(&sibling, "wasm32/release", "sibling");
        write(&sibling.join("native/target/wasm32").join(TAG), "tag");
        let before = files(&sibling);
        let tree = world.worktree("fresh");

        let mut cloned = world.clone(&tree, plain).await;

        cloned.sort_by(|a, b| a.profile.cmp(&b.profile));
        let from = sibling.to_string_lossy().into_owned();
        let got = |profile: &str| Cloned {
            profile: format!("native/target/{profile}"),
            from: from.clone(),
        };
        assert_eq!(cloned, [got("debug"), got("wasm32/release")]);
        let target = tree.join("native/target");
        assert_eq!(files(&target.join("debug")), TAKEN);
        assert_eq!(files(&target.join("wasm32/release")), TAKEN);
        assert!(target.join(TAG).is_file() && target.join("wasm32").join(TAG).is_file());
        assert_eq!(sh(&tree, &["status", "--porcelain"]).trim(), "");
        assert_eq!(files(&sibling), before);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn passes_over_a_checkout_that_is_building_and_leaves_nothing_without_another() {
        let world = World::new("busy");
        build(&world.at("repo"), "debug", "main");
        let sibling = world.worktree("sibling");
        build(&sibling, "debug", "sibling");
        // What a `cargo check` holds: the other lock file is free.
        let lock = |checkout: &Path| {
            let file = File::open(checkout.join("native/target/debug/.cargo-build-lock")).unwrap();
            file.try_lock().unwrap();
            file
        };
        let busy = lock(&sibling);
        let tree = world.worktree("fresh");
        let cloned = world.clone(&tree, plain).await;
        assert_eq!(cloned.len(), 1);
        assert_eq!(Path::new(&cloned[0].from), world.at("repo"));

        let _main = lock(&world.at("repo"));
        let second = world.worktree("second");
        assert_eq!(world.clone(&second, plain).await, []);
        assert!(!second.join("native/target").exists());
        // Not by closing it: a child another test is starting may have a copy of the descriptor.
        busy.unlock().unwrap();
        assert_eq!(world.clone(&second, plain).await.len(), 1);
    }

    #[test]
    fn frees_the_locks_while_a_starting_child_still_has_their_descriptors() {
        let world = World::new("inherited");
        let repo = world.at("repo");
        build(&repo, "debug", "main");
        let profile = repo.join("native/target/debug");
        let open = |name: &str| File::open(profile.join(name)).unwrap();
        let free = || {
            [".cargo-lock", ".cargo-build-lock"]
                .iter()
                .all(|name| open(name).try_lock().is_ok())
        };

        let held = hold(&profile).unwrap();
        // The same open file, as a child has it between its fork and its exec.
        let inherited: Vec<File> = held
            .iter()
            .map(|lock| lock.0.try_clone().unwrap())
            .collect();
        assert_eq!(inherited.len(), 2);
        assert!(!free());
        drop(held);
        assert!(free());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn prefers_the_checkout_with_the_same_lockfile() {
        let world = World::new("lockfile");
        build(&world.at("repo"), "debug", "same");
        let sibling = world.worktree("sibling");
        write(&sibling.join("native/Cargo.lock"), "two");
        build(&sibling, "debug", "newer but another lockfile");
        let tree = world.worktree("fresh");
        assert_eq!(world.clone(&tree, plain).await.len(), 1);
        let taken = tree.join("native/target/debug/deps/libserde-0a.rlib");
        assert_eq!(fs::read_to_string(taken).unwrap(), "same");

        // Another lockfile alone is still taken: cargo reuses the packages both lock.
        for built in [&tree, &world.at("repo")] {
            fs::remove_dir_all(built.join("native/target")).unwrap();
        }
        let cloned = world.clone(&tree, plain).await;
        assert_eq!(cloned.len(), 1);
        assert_eq!(Path::new(&cloned[0].from), sibling);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn follows_no_link_out_of_a_checkout() {
        use std::os::unix::fs::symlink;
        let world = World::new("links");
        let outside = world.at("outside");
        build(&outside, "debug", "another project");
        write(&outside.join("native/Cargo.toml"), "[workspace]\n");
        let sibling = world.worktree("sibling");
        let tree = world.worktree("fresh");
        let native = sibling.join("native");

        // On the way to `target`.
        fs::remove_dir_all(&native).unwrap();
        symlink(outside.join("native"), &native).unwrap();
        assert_eq!(world.clone(&tree, plain).await, []);

        // `target` itself.
        fs::remove_file(&native).unwrap();
        fs::create_dir(&native).unwrap();
        symlink(outside.join("native/target"), native.join("target")).unwrap();
        assert_eq!(world.clone(&tree, plain).await, []);

        // A profile, beside a triple's tag.
        fs::remove_file(native.join("target")).unwrap();
        write(&native.join("target").join(TAG), "tag");
        write(&native.join("target/wasm32").join(TAG), "tag");
        let profile = outside.join("native/target/debug");
        symlink(&profile, native.join("target/wasm32/debug")).unwrap();
        assert_eq!(world.clone(&tree, plain).await, []);
        assert!(!tree.join("native/target").exists());

        // One package's folder: the rest of the build is taken.
        fs::remove_dir_all(native.join("target")).unwrap();
        build(&sibling, "debug", "sibling");
        symlink(
            profile.join("build/serde"),
            native.join("target/debug/build/linked"),
        )
        .unwrap();
        assert_eq!(world.clone(&tree, plain).await.len(), 1);
        assert_eq!(files(&tree.join("native/target/debug")), TAKEN);

        // The new worktree's own folder: nothing is written into the other project.
        let second = world.worktree("second");
        fs::remove_dir_all(outside.join("native/target")).unwrap();
        fs::remove_dir_all(second.join("native")).unwrap();
        symlink(outside.join("native"), second.join("native")).unwrap();
        assert_eq!(world.clone(&second, plain).await, []);
        assert!(!outside.join("native/target").exists());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn touches_no_target_that_is_there_and_makes_none_git_would_show() {
        let world = World::new("kept");
        build(&world.at("repo"), "debug", "main");
        let tree = world.worktree("fresh");
        write(&tree.join("native/target/mine"), "mine");
        assert_eq!(world.clone(&tree, plain).await, []);
        assert_eq!(files(&tree.join("native/target")), ["mine"]);

        let open = world.worktree("open");
        write(&open.join(".gitignore"), "\n");
        assert_eq!(world.clone(&open, plain).await, []);
        assert!(!open.join("native/target").exists());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_unfinished_profile_is_removed_and_one_cargo_made_meanwhile_stays() {
        fn fails(from: &Path, to: &Path) -> io::Result<()> {
            if from.ends_with("build/serde") {
                return Err(io::ErrorKind::StorageFull.into());
            }
            plain(from, to)
        }
        /// Cargo starts its own build in the worktree while the clone runs.
        fn overtaken(from: &Path, to: &Path) -> io::Result<()> {
            if from.ends_with("build/serde") {
                let target = to.ancestors().nth(3).unwrap();
                write(&target.join("debug/.cargo-lock"), "cargo's");
            }
            plain(from, to)
        }
        let world = World::new("partial");
        build(&world.at("repo"), "debug", "main");
        let tree = world.worktree("fresh");
        assert_eq!(world.clone(&tree, fails).await, []);
        assert!(!tree.join("native/target").exists());

        let late = Instant::now();
        assert_eq!(
            clone_with(&git(), tree.to_str().unwrap(), late, plain).await,
            []
        );
        assert!(!tree.join("native/target").exists());

        assert_eq!(world.clone(&tree, overtaken).await, []);
        assert_eq!(
            files(&tree.join("native/target")),
            [TAG, "debug/.cargo-lock"]
        );
    }

    #[cfg(target_os = "macos")]
    #[tokio::test(flavor = "multi_thread")]
    async fn the_volume_s_own_clone_keeps_the_times_cargo_compares() {
        let world = World::new("times");
        build(&world.at("repo"), "debug", "main");
        let unit = "native/target/debug/build/serde/0a/out/libserde.rlib";
        let old = SystemTime::now() - Duration::from_secs(86_400);
        File::open(world.at("repo").join(unit))
            .unwrap()
            .set_modified(old)
            .unwrap();
        let tree = world.worktree("fresh");
        assert_eq!(clone_into(&git(), tree.to_str().unwrap()).await.len(), 1);
        let time = |checkout: PathBuf| fs::metadata(checkout.join(unit)).unwrap().modified();
        assert_eq!(time(tree).unwrap(), time(world.at("repo")).unwrap());
    }

    #[test]
    fn reads_the_package_a_manifest_names_or_says_it_cannot() {
        for (manifest, package) in [
            ("[package]\nname = \"a-b\" # c\n", Some(Some("a-b"))),
            ("[package] # c\nedition='2024'\nname='x'\n", Some(Some("x"))),
            (
                "[workspace]\nmembers = []\n[[bin]]\nname = \"y\"\n",
                Some(None),
            ),
            ("[package]\nversion = \"1\"\n[lib]\nname = \"z\"\n", None),
            ("package.name = \"x\"\n", None),
        ] {
            assert_eq!(
                package_of(manifest),
                package.map(|name| name.map(str::to_owned)),
                "{manifest}"
            );
        }
    }
}
