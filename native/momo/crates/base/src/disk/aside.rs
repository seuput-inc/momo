//! Takes build output out of a checkout by the folders themselves, never by a path read twice. Every folder on the way
//! is opened from the one above it without following a link, and a folder goes only while it is the very one that was
//! judged (its device and inode): whatever replaces a folder of the checkout meanwhile, a link out of it included,
//! nothing else is moved or deleted.
//!
//! `Judged` (what may go) → `SetAside` (moved out of the checkout in one step each) → `settle` (looked at again where
//! nobody reaches it by its name) → `confirm` (the last word, and the folders get the names of what is to be deleted)
//! → `Confirmed::free`. Until `confirm` it all can go back (`put_back`).
//!
//! A folder has one of two names beside the checkout. `HELD`: only moved, and nothing but the pass that moved it ever
//! touches it. One that could not go back keeps that name, and no later pass deletes it. `CONFIRMED`: its deletion was
//! decided, and the name says which folder it was decided for, so a later pass can finish that one and no other.

use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::tree::{live, under};
use crate::git::read::blocking;
use crate::server::{Fault, Scope};

/// Extra content checks that must hold before and after a move.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Proof {
    Basic,
    Cache,
    Stamp,
    Cargo,
    IdleCargo,
}

#[cfg(unix)]
impl Proof {
    fn requires_cargo(self) -> bool {
        matches!(self, Self::Cargo | Self::IdleCargo)
    }

    fn permits_links(self, entry: &str) -> bool {
        self == Self::Basic && !super::regenerable::node_cache_entry(entry)
    }
}

/// A folder of the checkout that the project makes again, as it was judged.
pub(super) struct Candidate {
    /// Relative, `/`-separated, without a slash at its end.
    pub entry: String,
    pub id: at::Id,
    /// When its install ended (`node_modules` alone): a package's own key file is no newer.
    pub installed: Option<SystemTime>,
    pub proof: Proof,
    pub merged: bool,
    /// An external Cargo invocation can use this checkout's target directory from a different cwd.
    pub _locks: Vec<crate::git::build_cache::Held>,
}

/// The only open files allowed here are the profile locks taken by this pass.
pub(super) fn readers<'a>(
    roots: &[&Path],
    candidates: impl Iterator<Item = &'a Candidate>,
) -> bool {
    #[cfg(target_os = "macos")]
    {
        let exempt: Vec<_> = candidates
            .flat_map(|c| c._locks.iter().map(|held| held.raw_fd()))
            .collect();
        super::temp_cleanup::open::busy(roots, &exempt)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (roots, candidates);
        false
    }
}

/// Whether anything in a build is open, asked of the build itself: Windows lists neither open files nor working
/// folders by path, so there each file and folder is tried. `processes_in` and `readers` answer elsewhere.
#[cfg(windows)]
pub(super) fn in_use(folder: (&Path, &str), locked: bool, scope: &Scope) -> bool {
    at::in_use(folder, locked, scope).unwrap_or(true)
}

/// Use the same view of Git's ignored entries at inspection and just before removal.
pub(super) fn build_entries(root: &Path, ignored: Vec<String>) -> Vec<String> {
    #[cfg(unix)]
    if let Some(index) = ignored.iter().position(|name| name == ".cache/")
        && let Some(children) =
            at::cache_children(root, ".cache", super::regenerable::momo_cache_entry)
    {
        let mut expanded = ignored;
        expanded.splice(index..=index, children);
        return expanded;
    }
    #[cfg(not(unix))]
    let _ = root;
    ignored
}

/// In a cache-only pass, expose the direct cache even when Git collapses
/// all of node_modules. Other children still count towards activity.
pub(super) fn cache_entries(root: &Path, ignored: Vec<String>) -> Vec<String> {
    let ignored = build_entries(root, ignored);
    #[cfg(unix)]
    {
        let mut expanded = Vec::new();
        for entry in ignored {
            if let Some(parent) = entry.strip_suffix('/')
                && Path::new(parent).ends_with("node_modules")
                && let Some(children) =
                    at::cache_children(root, parent, super::regenerable::node_cache_entry)
            {
                expanded.extend(children);
            } else {
                expanded.push(entry);
            }
        }
        expanded
    }
    #[cfg(not(unix))]
    ignored
}

/// The folders of one checkout that may go.
pub struct Judged {
    pub(super) expected: usize,
    pub(super) worktree: PathBuf,
    pub(super) activity: std::sync::Arc<super::facts::Activity>,
    pub(super) candidates: Vec<Candidate>,
    pub(super) cutoff: u64,
}

impl Judged {
    pub fn has_dependencies(&self) -> bool {
        self.candidates
            .iter()
            .any(|c| Path::new(&c.entry).ends_with("node_modules"))
    }

    /// A merged checkout with no safe way to restore its dependencies
    /// can still return its other verified outputs.
    pub fn keep_dependencies(&mut self) {
        let before = self.candidates.len();
        self.candidates
            .retain(|c| !Path::new(&c.entry).ends_with("node_modules"));
        self.expected -= before - self.candidates.len();
    }

    /// Ignored directories can acquire user files without changing git status
    /// or the directory id. Inspect their contents again with the locks held.
    pub(super) async fn recheck(self, scope: &Scope) -> Result<Option<Self>, Fault> {
        let scope = scope.clone();
        blocking(move || {
            let worktree = self.worktree.to_str()?;
            if self.activity.latest_write(worktree, &scope).ok()?? >= self.cutoff as f64
                || readers(&[&self.worktree], self.candidates.iter())
            {
                return None;
            }
            for candidate in &self.candidates {
                let place = Place {
                    worktree: &self.worktree,
                    entry: &candidate.entry,
                    moved: &[],
                    cutoff: self.cutoff,
                    proof: candidate.proof,
                    merged: candidate.merged,
                };
                let folder = (place.worktree, place.entry);
                if at::id(folder).ok()? != candidate.id
                    || at::keeps(folder, Some(&place), candidate.installed, None, &scope)
                        .ok()?
                        .is_some()
                {
                    return None;
                }
            }
            Some(self)
        })
        .await
    }

    /// A whole checkout can go only with exactly the ignored directories
    /// just inspected, still at their original identities.
    pub(super) fn matches(&self, ignored: Vec<String>) -> bool {
        let ignored = build_entries(&self.worktree, ignored);
        self.candidates.len() == ignored.len()
            && self
                .candidates
                .iter()
                .zip(ignored)
                .all(|(candidate, path)| {
                    path.strip_suffix('/') == Some(candidate.entry.as_str())
                        && at::id((&self.worktree, &candidate.entry))
                            .is_ok_and(|id| id == candidate.id)
                })
    }

    /// Moves the folders out of the checkout. `go` is asked right before each move and once after the last: at the
    /// first no everything is back in its place and the answer is none. Quick, so a caller whose state decides `go`
    /// can run it where that state cannot change in between.
    pub fn set_aside(self, go: &dyn Fn() -> bool) -> Option<SetAside> {
        let mut aside = SetAside {
            expected: self.expected,
            worktree: self.worktree,
            activity: self.activity,
            moved: Vec::new(),
            cutoff: self.cutoff,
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
                super::report_build_hold(&aside.worktree, &error);
            }
        }
        if free && go() {
            return Some(aside);
        }
        None
    }
}

struct Moved {
    candidate: Candidate,
    /// Its name now, beside the checkout.
    name: String,
}

/// Before the name of a folder that is only moved out: `.momo-aside-<token>-<checkout>`.
const HELD: &str = ".momo-aside-";
/// Before the name of a folder that is to be deleted: `.momo-freed-<its device and inode>-<checkout>`.
const CONFIRMED: &str = ".momo-freed-";

/// The folder a name says is to be deleted, and its checkout.
pub(super) fn confirmed(name: &str) -> Option<(&str, &str)> {
    name.strip_prefix(CONFIRMED)?.split_once('-')
}

fn checkout_name(worktree: &Path) -> io::Result<&str> {
    let name = worktree.file_name().and_then(|name| name.to_str());
    name.ok_or_else(|| io::Error::other("a checkout without a name"))
}

/// Folders moved out of their checkout, where nobody reaches them by their old names. All but `confirm` ends with every
/// one back in its place, a pass that is called off in the middle too (`Drop`).
pub struct SetAside {
    expected: usize,
    worktree: PathBuf,
    activity: std::sync::Arc<super::facts::Activity>,
    moved: Vec<Moved>,
    cutoff: u64,
}

impl Drop for SetAside {
    fn drop(&mut self) {
        self.put_back();
    }
}

impl SetAside {
    fn beside(&self) -> &Path {
        self.worktree.parent().unwrap_or(&self.worktree)
    }

    fn take(
        &mut self,
        #[cfg_attr(not(windows), allow(unused_mut))] mut candidate: Candidate,
    ) -> Result<(), String> {
        // Windows moves no folder with an open file in it, ours too. A build that starts now has files open there and
        // stops the move, or wrote after `cutoff`, which `settle` sees.
        #[cfg(windows)]
        candidate._locks.clear();
        let kept = |why: &dyn std::fmt::Display| format!("{}: {why}", candidate.entry);
        let token = super::random_token().map_err(|fault| kept(&fault.message))?;
        let checkout = checkout_name(&self.worktree).map_err(|error| kept(&error))?;
        let name = format!("{HELD}{token}-{checkout}");
        at::rename(
            (&self.worktree, &candidate.entry),
            (self.beside(), &name),
            candidate.id,
        )
        .map_err(|error| kept(&error))?;
        self.moved.push(Moved { candidate, name });
        Ok(())
    }

    /// Every folder back under its name. A build that began meanwhile may have made a new one: that stays, and so does
    /// the old one beside the checkout, which no later pass deletes.
    fn put_back(&mut self) {
        for moved in std::mem::take(&mut self.moved) {
            self.restore(&moved);
        }
    }

    fn restore(&self, moved: &Moved) {
        let entry = &moved.candidate.entry;
        let from = (self.beside(), moved.name.as_str());
        #[cfg(unix)]
        let back = at::rename(from, (&self.worktree, entry), moved.candidate.id);
        #[cfg(windows)]
        let back = at::put_back(from, (&self.worktree, entry), moved.candidate.id);
        if let Err(error) = back {
            eprintln!(
                "[disk-care] {} not put back, it stays in {}: {error}",
                under(&self.worktree.to_string_lossy(), entry).display(),
                self.beside().join(&moved.name).display()
            );
        }
    }

    /// The last look, now that nobody comes in by the old names: none, with everything back, when a process works in
    /// the checkout or in one of the folders. A folder that got something of a person's meanwhile goes back alone.
    pub async fn settle(
        mut self,
        git: &crate::git::run::Git,
        scope: &Scope,
    ) -> Result<Option<SetAside>, Fault> {
        let scope = scope.clone();
        let settled = blocking(move || {
            #[cfg(test)]
            super::facts::tests::stage("moved", &self.worktree);

            let out: Vec<(&str, PathBuf)> = (self.moved.iter())
                .map(|moved| {
                    let path = self.beside().join(&moved.name);
                    (moved.candidate.entry.as_str(), path)
                })
                .collect();
            let kept = (self.moved.iter())
                .map(|moved| {
                    let place = Place {
                        worktree: &self.worktree,
                        entry: &moved.candidate.entry,
                        moved: &out,
                        cutoff: self.cutoff,
                        proof: moved.candidate.proof,
                        merged: moved.candidate.merged,
                    };
                    let folder = (self.beside(), moved.name.as_str());
                    at::keeps(
                        folder,
                        Some(&place),
                        moved.candidate.installed,
                        None,
                        &scope,
                    )
                })
                .collect::<io::Result<Vec<_>>>()
                .ok()?;
            if !self.moved.is_empty()
                && self
                    .activity
                    .latest_write(self.worktree.to_str()?, &scope)
                    .ok()??
                    >= self.cutoff as f64
            {
                return None;
            }
            for (moved, why) in std::mem::take(&mut self.moved).into_iter().zip(kept) {
                match why {
                    None => self.moved.push(moved),
                    Some(why) => {
                        super::report_build_hold(
                            &self.worktree,
                            &format!("{}: {why}", moved.candidate.entry),
                        );
                        self.restore(&moved);
                    }
                }
            }
            Some(self)
        })
        .await?;
        let Some(aside) = settled else {
            return Ok(None);
        };
        aside.still_idle(git).await
    }

    /// A merge proof can involve several more Git reads and a session
    /// inventory. A reader that arrived during them must still win.
    pub async fn still_idle(self, git: &crate::git::run::Git) -> Result<Option<Self>, Fault> {
        if self.moved.is_empty() {
            return Ok(Some(self));
        }
        // An external git add -f can change the index during a merge
        // proof too. Check the original names at the last inspection.
        let tree = self.worktree.to_str().expect("UTF-8 worktree");
        let names: Vec<_> = self
            .moved
            .iter()
            .map(|m| m.candidate.entry.as_str())
            .collect();
        if super::facts::ignored_only(git, tree, &names).await?.len() != names.len()
            || super::facts::in_progress(git, tree).await?.is_some()
        {
            return Ok(None);
        }
        blocking(move || {
            let mut folders = vec![self.worktree.clone()];
            folders.extend(
                self.moved
                    .iter()
                    .map(|moved| self.beside().join(&moved.name)),
            );
            let folders: Vec<&Path> = folders.iter().map(PathBuf::as_path).collect();
            #[cfg(not(windows))]
            let used = super::facts::processes_in(&folders)
                || readers(&folders, self.moved.iter().map(|m| &m.candidate));
            #[cfg(windows)]
            let used = {
                let scope = Scope::detached();
                !super::facts::folders_free(folders[0], &scope)
                    || (self.moved.iter()).any(|m| in_use((self.beside(), &m.name), false, &scope))
            };
            if used {
                return None;
            }
            Some(self)
        })
        .await
    }

    /// The last word before the deletion: at a no of `go` everything is back in its place and the answer is none. From
    /// here on the folders have the names of what is to be deleted. Quick, as `Judged::set_aside`.
    pub fn confirm(mut self, go: &dyn Fn() -> bool) -> Option<Confirmed> {
        if !go() {
            return None;
        }
        let mut folders = Vec::new();
        let mut dependencies = Vec::new();
        for moved in std::mem::take(&mut self.moved) {
            let id = moved.candidate.id;
            let renamed = checkout_name(&self.worktree).and_then(|checkout| {
                let name = format!("{CONFIRMED}{}-{checkout}", id.text());
                at::rename((self.beside(), &moved.name), (self.beside(), &name), id)?;
                Ok(name)
            });
            match renamed {
                Ok(name) => {
                    if Path::new(&moved.candidate.entry).ends_with("node_modules") {
                        dependencies.push(moved.candidate.entry.clone());
                    }
                    folders.push(Deletion {
                        name,
                        id,
                        #[cfg(unix)]
                        links: moved.candidate.proof.permits_links(&moved.candidate.entry),
                        entry: moved.candidate.entry,
                    });
                }
                Err(error) => {
                    super::report_build_hold(
                        &self.worktree,
                        &format!("{}: {error}", moved.candidate.entry),
                    );
                    self.restore(&moved);
                }
            }
        }
        Some(Confirmed {
            expected: self.expected,
            beside: self.beside().to_owned(),
            worktree: self.worktree.clone(),
            dependencies,
            folders,
        })
    }
}

/// Folders whose deletion is decided. They are deleted without the repository lock and the folder claim, which others
/// wait for. What is not deleted here a later pass finishes (`facts::drop_confirmed`).
pub struct Confirmed {
    expected: usize,
    beside: PathBuf,
    worktree: PathBuf,
    /// Its name now, its identity and what it was in the checkout.
    folders: Vec<Deletion>,
    dependencies: Vec<String>,
}

struct Deletion {
    name: String,
    id: at::Id,
    entry: String,
    #[cfg(unix)]
    links: bool,
}

impl Confirmed {
    /// Only dependencies actually moved under their confirmed name can
    /// request the checkout's normal setup on a subsequent turn.
    pub fn dependencies(&self) -> &[String] {
        &self.dependencies
    }

    pub fn complete(&self) -> bool {
        !self.folders.is_empty() && self.expected == self.folders.len()
    }

    /// A finished worker can be reclaimed between scheduled passes.
    /// Keep logical sizes separate from actual available-space gains.
    pub async fn free_worker(self, scope: &Scope) -> Result<super::Sweep, Fault> {
        let mut baseline = super::care::FreeSpace::default();
        let parent = self.beside.clone();
        baseline.include(move || vec![parent]).await;
        let mut sweep = self.free_report(scope).await?;
        let logical = sweep.bytes;
        sweep.bytes = 0;
        if sweep.count > 0 {
            super::invalidate_usage();
        }
        if let Ok(super::Care::Desktop(service)) = super::current() {
            sweep.bytes = baseline.finish(&service, sweep.count > 0, false).await;
            service.report("worker-builds", serde_json::json!({
                "count":sweep.count, "sizeBytes":logical, "freedBytes":sweep.bytes, "kept":sweep.kept.values().sum::<usize>(), "keptReasons":sweep.kept, "failed":sweep.failed,
            }));
        }
        Ok(sweep)
    }

    /// The bytes and folders deleted.
    pub async fn free(self, scope: &Scope) -> Result<(u64, usize), Fault> {
        Ok(self.free_report(scope).await?.totals())
    }

    /// A failed unlink must not lose successful counts or prevent the next
    /// confirmed folder from going. A later pass can finish the remnant.
    pub async fn free_report(self, scope: &Scope) -> Result<super::Sweep, Fault> {
        let scope = scope.clone();
        blocking(move || {
            let mut freed = super::Sweep::default();
            if self.expected > self.folders.len() {
                freed
                    .kept
                    .insert("protected_cache".into(), self.expected - self.folders.len());
            }
            for folder in &self.folders {
                live(&scope)?;
                let path = self.beside.join(&folder.name);
                let bytes = super::sizes::measure(&path, None, 0.0, &scope).and_then(|usage| {
                    let at = (self.beside.as_path(), folder.name.as_str());
                    #[cfg(unix)]
                    let result = at::remove_build(at, folder.id, &scope, folder.links);
                    #[cfg(windows)]
                    let result = at::remove(at, folder.id, &scope);
                    result.map_err(|error| super::tree::fault(&error, "rm", &path))?;
                    Ok(usage.bytes)
                });
                match bytes {
                    Ok(bytes) => {
                        super::report_build_removed(&self.worktree, &folder.entry, bytes);
                        freed.add(bytes, 1);
                    }
                    Err(error) => {
                        live(&scope)?;
                        freed.fail_at("remove-build", &path, None, &error);
                    }
                }
            }
            Ok(freed)
        })
        .await?
    }
}

/// Whether a name says that a person's data or secrets are in the file: an environment file or a local database (its
/// journals too). A `.git` is a repository of its own.
pub(super) fn personal(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let end = name.rsplit_once('.').map_or("", |(_, end)| end);
    name == ".git"
        || name.starts_with(".env")
        || end == "env"
        || end.starts_with("sqlite")
        || matches!(end, "db" | "db3")
        || end.starts_with("db-")
        || end.starts_with("db3-")
}

/// Whether a name is a key's, one that is only the ending (`.key`) too.
pub(super) fn key(name: &str) -> bool {
    let end = name.rsplit_once('.').map_or("", |(_, end)| end);
    ["pem", "key", "p12", "pfx", "keystore"]
        .iter()
        .any(|kind| end.eq_ignore_ascii_case(kind))
        || [
            "id_rsa",
            "id_ed25519",
            "id_ecdsa",
            "credentials.json",
            "secrets.json",
            ".netrc",
            ".pypirc",
        ]
        .iter()
        .any(|key| name.eq_ignore_ascii_case(key))
}

const CARGO_TAG: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55\n# This file is a cache directory tag created by cargo.\n";
/// What a build script's unit keeps of its run, in `fingerprint/`: 16 hex digits.
const SCRIPT_RUN: &str = "run-build-script-build-script-build";

/// Whether `path` of a `target/` is a unit's own folder in Cargo's split layout: `build/<package>/<hash>`.
fn script_unit(path: &Path) -> bool {
    let hash = path.file_name().and_then(|name| name.to_str());
    hash.is_some_and(|hash| super::temp_sweep::hex(hash, 16))
        && path
            .parent()
            .and_then(Path::parent)
            .is_some_and(|build| build.ends_with("build"))
        && matches!(path.components().count(), 4 | 5)
}

/// Whether the file at `path` of a verified Cargo `target/` is none Cargo writes there.
fn cargo_input(path: &Path, name: &str) -> bool {
    if path.parent() == Some(Path::new("")) {
        return !matches!(
            name,
            "CACHEDIR.TAG"
                | ".rustc_info.json"
                | ".rustdoc_fingerprint.json"
                | ".future-incompat-report.json"
                | ".cargo-lock"
                | ".cargo-build-lock"
                | ".cargo-artifact-lock"
        );
    }
    !script_output(path) && source_file(path, name)
}

/// Earlier Cargo releases wrote `build/<crate>-<hash>/out`.
fn script_output(path: &Path) -> bool {
    path.ancestors().any(|a| {
        a.ends_with("out")
            && a.parent().is_some_and(|unit| {
                unit.parent().is_some_and(|p| p.ends_with("build"))
                    && unit
                        .file_name()
                        .and_then(|name| name.to_str())
                        .and_then(|name| name.rsplit_once('-'))
                        .is_some_and(|(package, hash)| {
                            !package.is_empty() && super::temp_sweep::hex(hash, 16)
                        })
            })
    })
}

fn source_file(path: &Path, name: &str) -> bool {
    matches!(
        name,
        "Cargo.toml" | "Cargo.lock" | "project.godot" | "pyproject.toml" | "tsconfig.json"
    ) || matches!(
        path.extension().and_then(|end| end.to_str()),
        Some("rs" | "tsx" | "jsx" | "swift" | "go" | "kt" | "java" | "py" | "vue" | "svelte")
    ) || name.ends_with(".ts") && !name.ends_with(".d.ts")
}

/// Whether the file at `path` in a `node_modules` is in a package's own folder: not at the top, not in a scope's, a
/// nested `node_modules`' or a tool's hidden folder (`.cache`). pnpm and bun keep packages in `.pnpm/<id>/node_modules`.
#[cfg(unix)]
fn in_a_package(path: &Path) -> bool {
    let folders = path.parent().unwrap_or(Path::new("")).components();
    let folders: Vec<_> = folders
        .map(|part| part.as_os_str().to_string_lossy())
        .collect();
    let folders: Vec<&str> = folders.iter().map(|name| name.as_ref()).collect();
    let folders = match folders.as_slice() {
        [".pnpm" | ".bun", _, "node_modules", rest @ ..] => rest,
        folders => folders,
    };
    let own = usize::from(folders.first().is_some_and(|name| name.starts_with('@'))) + 1;
    folders.len() >= own
        && folders.last() != Some(&"node_modules")
        && !folders.iter().any(|name| name.starts_with('.'))
}

/// Where a folder stands in its checkout, while it is there or moved out: its links are read from there.
#[cfg_attr(
    not(unix),
    allow(dead_code, reason = "Windows takes no build with a link in it")
)]
pub(super) struct Place<'a> {
    pub worktree: &'a Path,
    pub entry: &'a str,
    /// A write to any output keeps the incremental build of the whole checkout.
    pub cutoff: u64,
    pub proof: Proof,
    pub merged: bool,
    /// The folders that are out of the checkout now, and where each one is.
    pub moved: &'a [(&'a str, PathBuf)],
}

#[cfg(unix)]
impl Place<'_> {
    /// Where `path` of the checkout is now.
    fn now(&self, path: &Path) -> PathBuf {
        let out = self.moved.iter().find_map(|(entry, now)| {
            let rest = path.strip_prefix(entry).ok()?;
            Some(now.join(rest))
        });
        out.unwrap_or_else(|| self.worktree.join(path))
    }

    /// Whether the link at `path` of the checkout ends at something in the checkout. Every name on the way is read:
    /// one that is a link itself can lead out. A link that ends nowhere, or in a circle, proves nothing.
    pub(super) fn leads_inside(&self, path: &Path, to: &Path) -> bool {
        self.link_depth(path, to).is_some()
    }

    /// Counting the full chain lets an interrupted private scratch sweep
    /// unlink aliases before the links they depend on.
    pub(super) fn link_depth(&self, path: &Path, to: &Path) -> Option<u8> {
        use std::ffi::{OsStr, OsString};
        use std::os::unix::ffi::OsStrExt;
        let mut at = path.parent().unwrap_or(Path::new("")).to_owned();
        let mut ahead: Vec<OsString> = Vec::new();
        let mut links = 0;
        // The names as they are written: `Path::components` leaves out a `.` and a slash at the end, which only a folder
        // may have after it.
        let mut follow = |to: &Path, at: &mut PathBuf, ahead: &mut Vec<OsString>| {
            links += 1;
            let mut to = to.as_os_str().as_bytes();
            if to.starts_with(b"/") {
                let rest = to.strip_prefix(self.worktree.as_os_str().as_bytes());
                let Some(rest) = rest.filter(|rest| rest.is_empty() || rest[0] == b'/') else {
                    return false;
                };
                *at = PathBuf::new();
                to = rest;
            }
            let names = to.split(|byte| *byte == b'/').rev();
            ahead.extend(names.map(|name| OsStr::from_bytes(name).to_owned()));
            links <= 40
        };
        if !follow(to, &mut at, &mut ahead) {
            return None;
        }
        while let Some(name) = ahead.pop() {
            // Every name is looked for in a folder, `..` too: `app/..` leads nowhere when `app` is a file.
            let holder = self.now(&at).symlink_metadata();
            if !holder.is_ok_and(|meta| meta.is_dir()) {
                return None;
            }
            match name.as_bytes() {
                b"" | b"." => continue,
                b".." if at.pop() => continue,
                b".." => return None,
                _ => at.push(&name),
            }
            let now = self.now(&at);
            let meta = now.symlink_metadata().ok()?;
            if meta.is_symlink() {
                let to = std::fs::read_link(&now).ok()?;
                at.pop();
                if !follow(&to, &mut at, &mut ahead) {
                    return None;
                }
            }
        }
        Some(links)
    }
}

/// The calls, each relative to a folder held open. `(root, relative)`: `root` absolute and real.
#[cfg(unix)]
pub(super) mod at {
    pub(in crate::disk) mod generated;

    use std::ffi::{OsStr, OsString};
    use std::io::{self, Read};
    use std::os::fd::OwnedFd;
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Component, Path};
    use std::time::{Duration, SystemTime};

    use rustix::fs::{
        Access, AtFlags, Dir, FileType, Mode, OFlags, RenameFlags, Stat, accessat, fstat, open,
        openat, readlinkat, renameat_with, statat, unlinkat,
    };

    use crate::git::build_cache::{Held, profile_lock};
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

        pub fn text(self) -> String {
            format!("{:x}.{:x}", self.0, self.1)
        }
    }

    const FOLDER: OFlags = OFlags::RDONLY
        .union(OFlags::CLOEXEC)
        .union(OFlags::DIRECTORY)
        .union(OFlags::NOFOLLOW);
    const FILE: OFlags = OFlags::RDONLY
        .union(OFlags::CLOEXEC)
        .union(OFlags::NONBLOCK)
        .union(OFlags::NOFOLLOW);

    fn other(why: &'static str) -> io::Error {
        io::Error::other(why)
    }

    /// Down from `/`, one name at a time: a link anywhere on the way is an error.
    pub(in crate::disk) fn folder(path: &Path) -> io::Result<OwnedFd> {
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
        if relative.starts_with('/') || matches!(name, "" | "." | "..") {
            return Err(other("not a name in the checkout"));
        }
        let mut dir = folder(root)?;
        for part in Path::new(parents).components() {
            let Component::Normal(child) = part else {
                return Err(other("not a name in the checkout"));
            };
            dir = child_dir(&dir, child)?;
        }
        Ok((dir, name))
    }

    fn child_dir(parent: &OwnedFd, name: &OsStr) -> io::Result<OwnedFd> {
        let dir = openat(parent, name, FOLDER, Mode::empty())?;
        if fstat(&dir)?.st_dev != fstat(parent)?.st_dev {
            return Err(other("nested mount"));
        }
        Ok(dir)
    }

    /// The folder `name` of `dir`: a link or a file is an error.
    fn id_in(dir: &OwnedFd, name: &str) -> io::Result<Id> {
        let stat = statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::Directory
            || stat.st_dev != fstat(dir)?.st_dev
        {
            return Err(other("no longer a folder"));
        }
        Ok(Id::of(&stat))
    }

    pub fn id(at: (&Path, &str)) -> io::Result<Id> {
        let (dir, name) = holder(at)?;
        id_in(&dir, name)
    }

    fn same_holder(at: (&Path, &str), held: &OwnedFd) -> io::Result<bool> {
        let (current, _) = holder(at)?;
        Ok(Id::of(&fstat(&current)?) == Id::of(&fstat(held)?))
    }

    /// Moves the folder `id` from one name to an unused other one. Whatever else had its name goes straight back.
    pub fn rename(source: (&Path, &str), destination: (&Path, &str), id: Id) -> io::Result<()> {
        let (from, name) = holder(source)?;
        let (to, new) = holder(destination)?;
        if id_in(&from, name)? != id {
            return Err(other("replaced since it was judged"));
        }
        #[cfg(test)]
        super::super::facts::tests::stage("moving", source.0);
        renameat_with(&from, name, &to, new, RenameFlags::NOREPLACE)?;
        // A parent could have become a link during the move. These descriptors are still the way back
        // to the original directory, even when Git can no longer inspect its old path.
        if id_in(&to, new).is_ok_and(|moved| moved == id)
            && same_holder(source, &from).unwrap_or(false)
            && same_holder(destination, &to).unwrap_or(false)
        {
            return Ok(());
        }
        #[cfg(test)]
        super::super::facts::tests::stage("returning", source.0);
        // When its name is taken by now it keeps the new one, which marks nothing for deletion (`HELD`).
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

    /// Traditional porcelain can collapse an ignored cache's parent into
    /// one entry. Keep every sibling visible when expanding the parent.
    pub(in crate::disk) fn cache_children(
        root: &Path,
        parent: &str,
        recognized: fn(&str) -> bool,
    ) -> Option<Vec<String>> {
        let (dir, name) = holder((root, parent)).ok()?;
        let dir = child_dir(&dir, OsStr::new(name)).ok()?;
        let mut children = Vec::new();
        let mut known = false;
        for item in entries(&dir).ok()? {
            let name = item.os().to_str()?;
            if name.contains('\\') || name.chars().any(char::is_control) {
                return None;
            }
            let mut path = format!("{parent}/{name}");
            if item.kind == FileType::Directory {
                known |= recognized(&path);
                path.push('/');
            }
            children.push(path);
        }
        children.sort_unstable();
        known.then_some(children)
    }

    /// Read only bounded, regular files directly inside the directory we verified.
    fn contents(dir: &OwnedFd, name: &str) -> Option<Vec<u8>> {
        const LIMIT: u64 = 16 * 1024 * 1024;
        let file = std::fs::File::from(openat(dir, name, FILE, Mode::empty()).ok()?);
        let meta = file.metadata().ok()?;
        if !meta.is_file() || meta.len() > LIMIT {
            return None;
        }
        let mut data = Vec::new();
        file.take(LIMIT + 1).read_to_end(&mut data).ok()?;
        (data.len() as u64 <= LIMIT).then_some(data)
    }

    pub(in crate::disk) fn build_input(root: &Path, relative: &str) -> Option<String> {
        let (parent, name) = holder((root, relative)).ok()?;
        String::from_utf8(contents(&parent, name)?).ok()
    }

    fn cargo_build(dir: &OwnedFd, place: &super::Place<'_>) -> bool {
        let Some(parent) = place.entry.strip_suffix("target") else {
            return false;
        };
        let manifest = format!("{parent}Cargo.toml");
        // Use the held descriptor for the tag. After a rename the old
        // name can refer to a completely different build.
        let Some(tag) = contents(dir, "CACHEDIR.TAG") else {
            return false;
        };
        tag.starts_with(super::CARGO_TAG) && build_input(place.worktree, &manifest).is_some()
    }

    /// Vite gives its optimized dependencies a package.json, and Electron's installer can rewrite path.txt
    /// without relinking node_modules/.bin. Neither event dates an install or excuses a patched package.
    fn generated(root: &Path, dir: &Path, later: &[OsString]) -> bool {
        let Some(relative) = dir.strip_prefix(root).ok().and_then(Path::to_str) else {
            return false;
        };
        let Ok(dir) = folder(dir) else { return false };
        let json = |name| serde_json::from_slice::<serde_json::Value>(&contents(&dir, name)?).ok();
        let Some(package) = json("package.json") else {
            return false;
        };
        if relative == "electron" {
            let binary = if cfg!(target_os = "macos") {
                "Electron.app/Contents/MacOS/Electron"
            } else {
                "electron"
            };
            return later.len() == 1
                && later[0] == "path.txt"
                && package["name"] == "electron"
                && contents(&dir, "path.txt").as_deref() == Some(binary.as_bytes())
                && electron_version_matches(&dir, &package);
        }
        let parts: Vec<_> = relative.split('/').collect();
        let vite = match parts.as_slice() {
            [".vite", "deps" | "deps_ssr"] => true,
            [".vite", "vitest", key, "deps" | "deps_ssr"] => {
                key.len() == 40 && key.bytes().all(|b| b.is_ascii_hexdigit())
            }
            _ => false,
        };
        if !vite || package != serde_json::json!({"type":"module"}) {
            return false;
        }
        let Some(record) = json("_metadata.json") else {
            return false;
        };
        let Some(built) = statat(&dir, "_metadata.json", AtFlags::SYMLINK_NOFOLLOW)
            .ok()
            .as_ref()
            .and_then(written)
        else {
            return false;
        };
        if !["hash", "configHash", "lockfileHash", "browserHash"]
            .iter()
            .all(|name| {
                record[name].as_str().is_some_and(|hash| {
                    hash.len() == 8 && hash.bytes().all(|b| b.is_ascii_hexdigit())
                })
            })
        {
            return false;
        }
        let mut bundles = std::collections::HashSet::new();
        for kind in ["optimized", "chunks"] {
            let Some(entries) = record[kind].as_object() else {
                return false;
            };
            for entry in entries.values() {
                let Some(file) = entry["file"].as_str().filter(|file| file.ends_with(".js")) else {
                    return false;
                };
                bundles.insert(file);
            }
        }
        let Ok(files) = entries(&dir) else {
            return false;
        };
        let present = files
            .iter()
            .filter(|entry| entry.name.ends_with(b".js"))
            .count();
        present > 0
            && present == bundles.len()
            && files.iter().all(|file| {
                let Some(name) = file.os().to_str() else {
                    return false;
                };
                (matches!(name, "package.json" | "_metadata.json")
                    || bundles.contains(name.strip_suffix(".map").unwrap_or(name)))
                    && statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW).is_ok_and(|stat| {
                        FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile
                            && written(&stat).is_some_and(|at| at <= built)
                    })
            })
    }

    fn electron_version_matches(dir: &OwnedFd, package: &serde_json::Value) -> bool {
        let Ok(dist) = openat(dir, "dist", FOLDER, Mode::empty()) else {
            return false;
        };
        package["version"].as_str().is_some_and(|version| {
            !version.is_empty() && contents(&dist, "version").as_deref() == Some(version.as_bytes())
        })
    }

    /// `scripts/build-cache.ts` records every file it produced as `<bytes>:<mtimeMs>`. Read the stamp from the
    /// same directory handle being inspected. Its names are only lookup keys, never filesystem paths to open.
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Stamp {
        hash: String,
        out: std::collections::HashMap<String, String>,
    }

    impl Stamp {
        fn read(dir: &OwnedFd) -> Option<Self> {
            let stamp: Self = serde_json::from_slice(&contents(dir, ".build-stamp.json")?).ok()?;
            (stamp.hash.len() == 64
                && stamp.hash.bytes().all(|c| c.is_ascii_hexdigit())
                && stamp.out.contains_key("out/renderer/index.html"))
            .then_some(stamp)
        }

        fn matches(&mut self, at: &Path, stat: &Stat) -> bool {
            if at == Path::new(".build-stamp.json") {
                return true;
            }
            let Some(signature) = at
                .to_str()
                .and_then(|name| self.out.remove(&format!("out/{name}")))
            else {
                return false;
            };
            let Some((size, time)) = signature.split_once(':') else {
                return false;
            };
            let Some(mtime) =
                written(stat).and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
            else {
                return false;
            };
            let ms =
                mtime.as_secs() as f64 * 1000.0 + f64::from(mtime.subsec_nanos()) / 1_000_000.0;
            size.parse::<i64>() == Ok(stat.st_size)
                && time.parse::<f64>().is_ok_and(|t| (t - ms).abs() < 0.001)
        }
    }

    /// Why the folder has to stay whole, or none: something in it is a person's by its name (`personal`), a file or
    /// folder of it cannot be read, a link leads out of the checkout or nowhere, or there is a socket or device. A key
    /// counts too, unless a package came with it (`installed`: when the packages did). Only a basic inspection can
    /// accept links that stay inside the checkout, e.g. package-manager shims. `place`
    /// none: a previously confirmed deletion. A recent write or an incomplete activity check returns an error so
    /// the caller keeps every folder of the checkout, including those already moved.
    pub fn keeps(
        at: (&Path, &str),
        place: Option<&super::Place>,
        installed: Option<SystemTime>,
        locks: Option<&mut Vec<Held>>,
        scope: &Scope,
    ) -> io::Result<Option<String>> {
        let (parent, name) = holder(at)?;
        let dir = child_dir(&parent, OsStr::new(name))?;
        if let Some(place) = place
            && super::super::regenerable::momo_cache_entry(place.entry)
            && !generated::verified(&dir, place.entry, scope)?
        {
            return Ok(Some("unverified Momo build cache".to_owned()));
        }
        let cargo =
            place.is_some_and(|p| Path::new(p.entry).ends_with("target") && cargo_build(&dir, p));
        if place.is_some_and(|p| p.proof.requires_cargo()) && !cargo {
            return Ok(Some("unverified Cargo build".to_owned()));
        }
        let stamped = place.is_some_and(|p| p.proof == super::Proof::Stamp);
        let stamp = stamped.then(|| Stamp::read(&dir)).flatten();
        let node_cache =
            place.is_some_and(|p| super::super::regenerable::node_cache_entry(p.entry));
        let mut look = Look {
            cargo,
            cargo_output: false,
            node_cache,
            tagged_node_cache: node_cache
                && contents(&dir, "CACHEDIR.TAG").is_some_and(|tag| {
                    tag.starts_with(super::super::regenerable::CACHEDIR_SIGNATURE)
                }),
            // Under pressure a cache may otherwise be only 30 minutes old.
            // A compiler's incremental state still gets its normal grace.
            incremental_cutoff: place.filter(|place| !place.merged).and_then(|place| {
                let normal =
                    crate::clock::now_ms().saturating_sub(super::super::MIN_ARTIFACT_IDLE_MS);
                (place.cutoff > normal).then_some(Duration::from_millis(normal))
            }),
            place,
            installed,
            locks,
            scope,
            kept: (stamped && stamp.is_none()).then(|| "no valid build stamp".to_owned()),
            stamp,
        };
        look.idle(&fstat(&dir)?)?;
        // Expanding node_modules for the activity check omitted the
        // parent itself. Our own move updates it, so check it only here.
        if node_cache && place.is_some_and(|p| p.moved.is_empty()) {
            look.idle(&fstat(&parent)?)?;
        }
        if place.is_some()
            && let Some(receipt) = installed
            && !super::super::saved::installed_untouched(&at.0.join(at.1), receipt, generated)
        {
            look.kept = Some("changed after its install".to_owned());
        }
        look.inside(&dir, Path::new(""), None)?;
        // In another project's linked checkout a tag and manifest alone
        // do not identify a Cargo run. Require its output on both walks.
        if place.is_some_and(|p| p.proof == super::Proof::IdleCargo) && !look.cargo_output {
            return Ok(Some("no Cargo output".to_owned()));
        }
        if look.stamp.is_some_and(|stamp| !stamp.out.is_empty()) {
            return Ok(Some("incomplete build output".to_owned()));
        }
        Ok(look.kept)
    }

    struct Look<'a> {
        cargo: bool,
        cargo_output: bool,
        node_cache: bool,
        tagged_node_cache: bool,
        incremental_cutoff: Option<Duration>,
        place: Option<&'a super::Place<'a>>,
        installed: Option<SystemTime>,
        locks: Option<&'a mut Vec<Held>>,
        scope: &'a Scope,
        kept: Option<String>,
        stamp: Option<Stamp>,
    }

    // Cargo now puts the hash in its own directory. Only a build-script
    // run (not a library fingerprint) can account for generated Rust.
    // Read the sibling through the held directory even after the move.
    fn script_run(dir: &OwnedFd, path: &Path) -> Option<SystemTime> {
        if !super::script_unit(path) {
            return None;
        }
        let fp = openat(dir, "fingerprint", FOLDER, Mode::empty()).ok()?;
        let mut file =
            std::fs::File::from(openat(&fp, super::SCRIPT_RUN, FILE, Mode::empty()).ok()?);
        let meta = file.metadata().ok()?;
        if !meta.is_file() || meta.len() != 16 {
            return None;
        }
        let mut digest = [0; 16];
        file.read_exact(&mut digest).ok()?;
        if !super::super::temp_sweep::hex(std::str::from_utf8(&digest).ok()?, 16) {
            return None;
        }
        meta.modified().ok()
    }

    impl Look<'_> {
        // Momo writes node_modules/.cache/tsc/check.tsbuildinfo. A
        // matching extension alone never proves an incremental build.
        fn node_output(&self, dir: &OwnedFd, at: &Path, name: &str) -> bool {
            if self.tagged_node_cache
                && (at == Path::new("CACHEDIR.TAG")
                    || matches!(
                        at.extension().and_then(OsStr::to_str),
                        Some("bin" | "cache" | "pack")
                    ))
            {
                return true;
            }
            at.extension().is_some_and(|e| e == "tsbuildinfo")
                && contents(dir, name)
                    .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
                    .is_some_and(|record| {
                        record["version"].is_string()
                            && record["fileNames"].as_array().is_some_and(|files| {
                                !files.is_empty()
                                    && files.iter().all(serde_json::Value::is_string)
                                    && record["fileInfos"]
                                        .as_array()
                                        .is_some_and(|info| info.len() == files.len())
                            })
                    })
        }

        fn idle(&self, stat: &Stat) -> io::Result<()> {
            if let Some(place) = self.place
                && written(stat)
                    .and_then(|at| at.duration_since(SystemTime::UNIX_EPOCH).ok())
                    .is_none_or(|age| age >= Duration::from_millis(place.cutoff))
            {
                return Err(other("recent build activity"));
            }
            Ok(())
        }

        // A tag proves the tool owns the cache, not a loose source file someone put there.
        fn unexpected_input(&self, path: &Path, name: &str) -> bool {
            let Some(place) = self.place else {
                return false;
            };
            let Some(cache) = Path::new(place.entry).file_name().and_then(OsStr::to_str) else {
                return false;
            };
            let top = path.parent() == Some(Path::new(""));
            if cache == "node_modules" {
                return top && !super::super::saved::INSTALL_MARKERS.contains(&name);
            }
            if !matches!(cache, "target" | "out" | "dist") || self.stamp.is_some() {
                return false;
            }
            // A build command proves the output directory, not a document
            // copied there. Stamped Momo output was checked above.
            if matches!(cache, "dist" | "out")
                && path.extension().is_some_and(|ext| {
                    ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("pdf")
                })
            {
                return true;
            }
            if place.proof.requires_cargo() {
                return super::cargo_input(path, name);
            }
            !(cache == "target" && super::script_output(path)) && super::source_file(path, name)
        }

        /// Keep checking times after finding personal data. A fresh file in a kept folder protects its siblings too.
        fn inside(
            &mut self,
            dir: &OwnedFd,
            path: &Path,
            script: Option<SystemTime>,
        ) -> io::Result<()> {
            if self.scope.cancelled() {
                return Err(other("cancelled"));
            }
            for entry in entries(dir)? {
                let at = path.join(entry.os());
                let stat = statat(dir, entry.os(), AtFlags::SYMLINK_NOFOLLOW)?;
                self.idle(&stat)?;
                if let Some(cutoff) = self.incremental_cutoff
                    && self.kept.is_none()
                    && (at.extension().is_some_and(|ext| ext == "tsbuildinfo")
                        || at.iter().any(|name| name == "incremental")
                        || (self.place.is_some_and(|place| {
                            place
                                .entry
                                .rsplit('/')
                                .next()
                                .is_some_and(|entry| entry.starts_with(".next"))
                        }) && at.starts_with("cache")))
                    && written(&stat)
                        .and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok())
                        .is_none_or(|time| time >= cutoff)
                {
                    self.kept = Some("recent incremental compilation".to_owned());
                }
                if FileType::from_raw_mode(stat.st_mode) == FileType::Directory {
                    let inner = child_dir(dir, entry.os())?;
                    if Id::of(&fstat(&inner)?) != Id::of(&stat) {
                        return Err(other("nested folder changed"));
                    }
                    // The same run covers all descendants, including a nested out/.
                    let generated = if script.is_none() && self.cargo && entry.os() == "out" {
                        script_run(dir, path)
                    } else {
                        script
                    };
                    self.inside(&inner, &at, generated)?;
                }
                let name = entry.os().to_string_lossy();
                if let Some(locks) = self.locks.as_mut()
                    && profile_lock(&name)
                {
                    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
                        return Err(other("invalid Cargo lock"));
                    }
                    let lock = openat(dir, entry.os(), FILE, Mode::empty())?;
                    locks.push(Held::exclusive(lock.into())?);
                }
                if self.kept.is_some() {
                    continue;
                }
                let holds = |what: &str| Some(format!("{} is {what}", at.display()));
                if super::personal(&name) || super::key(&name) && !self.shipped(&stat, &at) {
                    self.kept = holds("somebody's data");
                    continue;
                }
                match FileType::from_raw_mode(stat.st_mode) {
                    FileType::RegularFile => {
                        self.cargo_output |= self.cargo
                            && (profile_lock(&name) || at == Path::new(".rustc_info.json"));
                        let generated = name.ends_with(".rs")
                            && script.is_some_and(|end| written(&stat).is_some_and(|at| at <= end));
                        if self.node_cache
                            && (entry.os().to_str().is_none() || !self.node_output(dir, &at, &name))
                        {
                            self.kept = holds("an unverified cache file");
                        } else if !generated && self.unexpected_input(&at, &name) {
                            self.kept = holds("an unverified source or local file");
                        } else if accessat(dir, entry.os(), Access::READ_OK, AtFlags::empty())
                            .is_err()
                        {
                            self.kept = holds("not readable");
                        } else if self
                            .stamp
                            .as_mut()
                            .is_some_and(|stamp| !stamp.matches(&at, &stat))
                        {
                            self.kept = holds("different from the build stamp");
                        }
                    }
                    FileType::Directory => {}
                    FileType::Symlink => {
                        let Some(place) = self.place.filter(|p| p.proof.permits_links(p.entry))
                        else {
                            self.kept = holds("a link in a build cache");
                            continue;
                        };
                        let to = readlinkat(dir, entry.os(), Vec::new())?;
                        let to = Path::new(OsStr::from_bytes(to.to_bytes()));
                        if !place.leads_inside(&Path::new(place.entry).join(&at), to) {
                            self.kept = holds("a link out of the checkout or to nothing");
                        }
                    }
                    _ => self.kept = holds("neither a file nor a folder"),
                }
            }
            Ok(())
        }

        /// Whether the key came with a package's install: in the package's own folder, and neither written nor put
        /// there since. A copy can carry an old time of writing, never an old time of change.
        #[allow(
            clippy::unnecessary_cast,
            clippy::cast_possible_wrap,
            reason = "the nanoseconds are signed on macOS and unsigned on Linux"
        )]
        fn shipped(&self, stat: &Stat, path: &Path) -> bool {
            let Some(installed) = self.installed.filter(|_| super::in_a_package(path)) else {
                return false;
            };
            let put = time(stat.st_ctime as i64, stat.st_ctime_nsec as i64);
            let known = |at: Option<SystemTime>| at.is_some_and(|at| at <= installed);
            FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile
                && known(written(stat))
                && known(put)
        }
    }

    #[allow(
        clippy::unnecessary_cast,
        clippy::cast_possible_wrap,
        reason = "the nanoseconds are signed on macOS and unsigned on Linux"
    )]
    fn written(stat: &Stat) -> Option<SystemTime> {
        time(stat.st_mtime as i64, stat.st_mtime_nsec as i64)
    }

    /// A file's time as `Metadata::modified` gives it, to the nanosecond; none before 1970, which no install is.
    fn time(seconds: i64, nanos: i64) -> Option<SystemTime> {
        let since = Duration::new(seconds.try_into().ok()?, nanos.try_into().ok()?);
        SystemTime::UNIX_EPOCH.checked_add(since)
    }

    /// Deletes the folder `id` and what is in it, following no link.
    pub fn remove(at: (&Path, &str), id: Id, scope: &Scope) -> io::Result<()> {
        remove_build(at, id, scope, false)
    }

    pub(super) fn remove_build(
        at: (&Path, &str),
        id: Id,
        scope: &Scope,
        links: bool,
    ) -> io::Result<()> {
        let (parent, name) = holder(at)?;
        let dir = match child_dir(&parent, OsStr::new(name)) {
            // Another pass finished it.
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            dir => dir?,
        };
        if Id::of(&fstat(&dir)?) != id {
            return Err(other("replaced since it was moved out"));
        }
        empty(&dir, scope, links)?;
        if id_in(&parent, name)? != id {
            return Err(other("replaced during deletion"));
        }
        gone(unlinkat(&parent, name, AtFlags::REMOVEDIR))
    }

    fn gone(done: rustix::io::Result<()>) -> io::Result<()> {
        match done {
            Err(rustix::io::Errno::NOENT) => Ok(()),
            done => Ok(done?),
        }
    }

    fn empty(dir: &OwnedFd, scope: &Scope, links: bool) -> io::Result<()> {
        if scope.cancelled() {
            return Err(other("cancelled"));
        }
        for entry in entries(dir)? {
            let stat = statat(dir, entry.os(), AtFlags::SYMLINK_NOFOLLOW)?;
            let kind = FileType::from_raw_mode(stat.st_mode);
            let allowed = matches!(kind, FileType::RegularFile | FileType::Directory)
                || links && kind == FileType::Symlink;
            if kind != entry.kind || !allowed {
                return Err(other("unexpected entry during deletion"));
            }
            let mut flags = AtFlags::empty();
            if kind == FileType::Directory {
                let inner = child_dir(dir, entry.os())?;
                if Id::of(&fstat(&inner)?) != Id::of(&stat) {
                    return Err(other("replaced before descent"));
                }
                empty(&inner, scope, links)?;
                if Id::of(&statat(dir, entry.os(), AtFlags::SYMLINK_NOFOLLOW)?) != Id::of(&stat) {
                    return Err(other("replaced during deletion"));
                }
                flags = AtFlags::REMOVEDIR;
            }
            gone(unlinkat(dir, entry.os(), flags))?;
        }
        Ok(())
    }
}

#[cfg(not(unix))]
#[path = "aside/windows.rs"]
pub(super) mod at;

/// What Windows runs, tested where it cannot.
#[cfg(all(unix, test))]
#[path = "aside/windows.rs"]
mod windows;

#[cfg(test)]
#[path = "aside/windows_tests.rs"]
mod windows_tests;

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    #[test]
    fn cache_only_splits_node_modules_without_following_links_or_hiding_siblings() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let modules = root.join("web/node_modules");
        fs::create_dir_all(modules.join(".cache")).unwrap();
        fs::create_dir(modules.join("pkg")).unwrap();
        fs::write(modules.join("notes"), "mine").unwrap();
        let ignored = vec!["web/node_modules/".to_owned()];
        assert_eq!(build_entries(&root, ignored.clone()), ignored);
        assert_eq!(
            cache_entries(&root, ignored.clone()),
            [
                "web/node_modules/.cache/",
                "web/node_modules/notes",
                "web/node_modules/pkg/"
            ]
        );
        fs::rename(&modules, root.join("real")).unwrap();
        symlink("../real", &modules).unwrap();
        assert_eq!(cache_entries(&root, ignored.clone()), ignored);
    }

    #[test]
    fn cache_only_keeps_unknown_files_and_links_even_inside_the_checkout() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let check = |entry, proof| {
            let place = Place {
                worktree: &root,
                entry,
                cutoff: u64::MAX,
                proof,
                merged: true,
                moved: &[],
            };
            at::keeps((&root, entry), Some(&place), None, None, &Scope::detached()).unwrap()
        };
        let node = "web/node_modules/.cache";
        let cache = root.join(node);
        fs::create_dir_all(cache.join("tsc")).unwrap();
        fs::write(
            cache.join("tsc/check.tsbuildinfo"),
            r#"{"version":"6.0","fileNames":["a.ts"],"fileInfos":["a"]}"#,
        )
        .unwrap();
        assert_eq!(check(node, Proof::Basic), None);
        fs::write(cache.join("notes.txt"), "mine").unwrap();
        assert!(check(node, Proof::Basic).is_some());
        fs::remove_file(cache.join("notes.txt")).unwrap();
        fs::write(cache.join("malformed.tsbuildinfo"), "mine").unwrap();
        assert!(check(node, Proof::Basic).is_some());
        fs::remove_file(cache.join("malformed.tsbuildinfo")).unwrap();
        symlink("tsc", cache.join("link")).unwrap();
        assert!(check(node, Proof::Basic).is_some());
    }

    #[test]
    fn cache_only_keeps_a_cargo_build_with_an_internal_link() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        fs::create_dir_all(root.join("target/debug")).unwrap();
        fs::write(root.join("Cargo.toml"), "[workspace]").unwrap();
        fs::write(root.join("target/CACHEDIR.TAG"), CARGO_TAG).unwrap();
        let place = Place {
            worktree: &root,
            entry: "target",
            cutoff: u64::MAX,
            proof: Proof::Cargo,
            merged: true,
            moved: &[],
        };
        let keeps = || {
            at::keeps(
                (&root, "target"),
                Some(&place),
                None,
                None,
                &Scope::detached(),
            )
            .unwrap()
        };
        assert_eq!(keeps(), None);
        symlink("debug", root.join("target/alias")).unwrap();
        assert!(keeps().is_some());
        let at = (root.as_path(), "target");
        assert!(at::remove(at, at::id(at).unwrap(), &Scope::detached()).is_err());
        assert!(root.join("target/alias").is_symlink());
    }
}
