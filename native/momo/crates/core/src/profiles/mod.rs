//! Local profiles: separate data spaces on this computer, each owning its own projects. Distinct from the *display*
//! profile (prefs `userProfile`: how the agent addresses the person), which stays one per computer.
//!
//! - **Files.** `<userData>/profiles/registry.json` lists the profiles and the active one; each profile's own folder
//!   `<userData>/profiles/<id>/projects.json` holds the projects it owns (their folders, the worktree folders cut from
//!   them, when it took them). A project folder has at most one owner; its sessions and its keyed sidebar entries
//!   (group, color, emoji, pin, mute: keyed by the folder) go wherever the folder goes. Session files stay where stock
//!   omp writes them: a profile owns them through their folder, never by copying them.
//! - **Migration.** A computer without a registry gets one with the `default` profile active; the first view hands
//!   `default` every listed project nobody owns, so a single-profile person sees exactly what they saw before. A
//!   registry lost while profile folders remain adopts those folders instead of forgetting them. A project folder
//!   nobody owns (one sessions brought in later) goes to the profile active when the sidebar first lists it.
//! - **Containment.** A profile id is `[a-z0-9-]`, at most 40 bytes, never a Windows device name; every file read or
//!   written is under `<userData>/profiles`, and a symlink or junction anywhere on that way is refused, so no id and no
//!   planted link can reach outside the app's own folder.
//! - **Transfer.** Moving a project between profiles is staged through a journal (`profiles/transfer.json`): the
//!   journal (`prepared`), the target's file with the project, the journal again (`committed`), the source's file
//!   without it, then the journal goes. Every operation first finishes or undoes a journal it finds: `prepared` rolls
//!   back (the project stays with its source only), `committed` rolls forward (with its target only). A cut-off or
//!   failed transfer therefore never leaves a project owned by both profiles or by neither.
//! - **Deleting.** Deleting a profile removes its folder for good: no backup or archive copy is made (the owner's
//!   rule). The active profile, `default` and the last profile cannot be deleted, nor one that still owns projects
//!   (move or remove them first), and the call has to name the profile it deletes (`confirm`).
//! - **Releasing.** A project that leaves the sidebar list lets go of its owner (`release`), so an emptied profile can
//!   be deleted and the folder, listed again later, goes to the profile active then. The person's removal releases the
//!   active profile's project only (another profile's is refused); one that left by itself, whichever owns it.
//! - **Writes.** Each file is replaced whole through `disk::tree::write_atomic_if`. Not `write_kept`: a transfer must
//!   know at once whether a step landed, and a write kept for later would land after its rollback.

pub(crate) mod ipc;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::server::Fault;

/// The profile every existing computer starts with; it can be renamed, never deleted.
pub const DEFAULT_ID: &str = "default";
const DIR: &str = "profiles";
const REGISTRY: &str = "registry.json";
const PROJECTS: &str = "projects.json";
const JOURNAL: &str = "transfer.json";
const VERSION: u32 = 1;
/// A profile's name, in characters.
pub const MAX_NAME: usize = 40;
const MAX_ID: usize = 40;
pub const MAX_PROFILES: usize = 32;
const MAX_PATH: usize = 4096;
/// Names Windows keeps for devices: a folder named so cannot be made or opened as a folder.
const RESERVED: [&str; 22] = [
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// One lock for every profile operation of this process: they are rare and each reads several files.
static LOCK: Mutex<()> = Mutex::new(());

fn lock() -> MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// A failure the renderer names by its code (`ipcError.<code>`): the message carries the `[code] ` marker.
fn refusal(code: &'static str, message: impl Into<String>) -> Fault {
    Fault::new(code, format!("[{code}] {}", message.into()))
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as i64)
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    pub id: String,
    /// Empty for `default` until the person names it (the page shows its own word for it).
    pub name: String,
    pub created_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct Registry {
    version: u32,
    active: String,
    profiles: Vec<Profile>,
}

/// A project a profile owns.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct OwnedProject {
    pub path: String,
    pub claimed_at: i64,
    /// The linked worktree folders cut from it, as the sidebar last named them: they go with it.
    #[serde(default)]
    pub worktrees: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct ProjectsFile {
    version: u32,
    projects: Vec<OwnedProject>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Phase {
    Prepared,
    Committed,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct Journal {
    version: u32,
    phase: Phase,
    from: String,
    to: String,
    record: OwnedProject,
}

/// A profile as the page lists it.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProfileState {
    pub id: String,
    pub name: String,
    pub created_at: i64,
    pub projects: Vec<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct State {
    pub active: String,
    pub profiles: Vec<ProfileState>,
}

/// What the sidebar of the active profile shows of a computer's project list.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct View {
    pub active: String,
    /// Listed projects another profile owns: hidden here, with their sessions.
    pub foreign: Vec<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Transferred {
    pub state: State,
    /// The target's other projects whose folder has the same name: kept apart (nothing merges), the page says so.
    pub same_name: Vec<String>,
}

/// Who lets go of a project that left the sidebar list.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Release {
    /// The person removed it: the active profile's only; another profile's is refused (a window or a paired device
    /// that read an older list), so nothing is released.
    Active,
    /// It left the list by itself (its last session ended, it turned out to be a worktree): no profile shows it any
    /// more, so whichever profile owns it lets go.
    Ended,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Released {
    pub state: State,
    /// The folders let go of, as their owners had them.
    pub released: Vec<String>,
}

/// Writes a whole file in one step; a test hands in one that fails on cue.
pub type Writer = dyn Fn(&Path, &[u8]) -> Result<(), Fault> + Send + Sync;

fn write_atomic(file: &Path, bytes: &[u8]) -> Result<(), Fault> {
    crate::disk::tree::write_atomic_if(file, bytes, None, 0o700, &|| true).map(|_| ())
}

/// The profiles of one `<userData>`.
pub struct Profiles<'w> {
    user_data: PathBuf,
    write: &'w Writer,
}

/// Whether `id` names a profile folder that stays inside `profiles/` on every OS.
pub fn valid_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= MAX_ID
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
        && bytes[0] != b'-'
        && bytes[bytes.len() - 1] != b'-'
        && !RESERVED.contains(&id)
}

/// How two project folders compare: Windows folders ignore case and either slash; a trailing separator never counts.
pub fn key_for(path: &str, windows: bool) -> String {
    let mut key = if windows {
        path.replace('\\', "/").to_lowercase()
    } else {
        path.to_string()
    };
    while key.len() > 1 && key.ends_with('/') && !(windows && key.len() == 3 && key.ends_with(":/"))
    {
        key.pop();
    }
    key
}

/// A project folder's key on this computer. On Unix an existing folder is keyed by its real path, as the app lists a
/// folder since v0.7.5 (`canonicalCwd`): v0.7.4 stored `/tmp/x` as the person reached it, and the `/private/tmp/x`
/// the app sends now must still be that profile's, never a second folder another profile could claim. A missing or
/// unreadable folder keeps its path; Windows keeps the spelling (`canonicalCwd` does not resolve there).
pub(crate) fn key(path: &str) -> String {
    #[cfg(unix)]
    if Path::new(path).is_absolute()
        && let Ok(real) = std::fs::canonicalize(path)
        && let Some(real) = real.to_str()
    {
        return key_for(real, false);
    }
    key_for(path, cfg!(windows))
}

/// A profile's stored folders by their real paths, written back by the caller: a folder v0.7.4 stored through a symlink
/// (`/tmp/x`) is matched by `key` only while the link resolves, so once the link is deleted the profile would hold a
/// dead path and another profile could claim the real folder. An entry already listed by its real path absorbs the
/// linked one (both worktree lists, the earlier claim). A folder that does not resolve keeps its path.
fn real_paths(projects: &mut Vec<OwnedProject>) {
    #[cfg(unix)]
    {
        let mut merged: Vec<OwnedProject> = Vec::with_capacity(projects.len());
        for mut entry in std::mem::take(projects) {
            if Path::new(&entry.path).is_absolute()
                && let Ok(real) = std::fs::canonicalize(&entry.path)
                && let Some(real) = real.to_str()
            {
                entry.path = real.to_string();
            }
            match merged
                .iter_mut()
                .find(|kept| key(&kept.path) == key(&entry.path))
            {
                Some(kept) => {
                    kept.claimed_at = kept.claimed_at.min(entry.claimed_at);
                    let all: BTreeSet<String> =
                        kept.worktrees.drain(..).chain(entry.worktrees).collect();
                    kept.worktrees = all.into_iter().collect();
                }
                None => merged.push(entry),
            }
        }
        *projects = merged;
    }
    #[cfg(not(unix))]
    let _ = projects;
}

/// A folder's last name, as two folders' names compare.
fn base_name(path: &str) -> String {
    let key = key_for(path, true);
    key.rsplit('/').next().unwrap_or_default().to_string()
}

/// A project folder the sidebar lists: absolute, bounded, no `..` step, no NUL.
fn valid_project(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= MAX_PATH
        && !path.contains('\0')
        && Path::new(path).is_absolute()
        && !path.split(['/', '\\']).any(|part| part == "..")
}

fn valid_name(name: &str) -> Result<String, Fault> {
    let name = name.trim();
    let count = name.chars().count();
    if count == 0 || count > MAX_NAME || name.chars().any(char::is_control) {
        return Err(refusal(
            "profile_name_invalid",
            format!("A profile name has 1 to {MAX_NAME} characters"),
        ));
    }
    Ok(name.to_string())
}

/// Refuses a symlink or junction at `path` (Rust reports a Windows junction as a symlink too).
fn refuse_link(path: &Path) -> Result<(), Fault> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(refusal(
            "profile_path_invalid",
            format!("{} is a link", path.display()),
        )),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(Fault::new("io", format!("{}: {error}", path.display()))),
    }
}

impl<'w> Profiles<'w> {
    pub fn new(user_data: &Path) -> Profiles<'static> {
        Profiles {
            user_data: user_data.to_path_buf(),
            write: &write_atomic,
        }
    }

    #[cfg(test)]
    pub fn with_writer(user_data: &Path, write: &'w Writer) -> Profiles<'w> {
        Profiles {
            user_data: user_data.to_path_buf(),
            write,
        }
    }

    fn root(&self) -> Result<PathBuf, Fault> {
        let root = self.user_data.join(DIR);
        refuse_link(&root)?;
        if root.exists() {
            self.contained(&root)?;
        }
        Ok(root)
    }

    fn profile_dir(&self, id: &str) -> Result<PathBuf, Fault> {
        if !valid_id(id) {
            return Err(refusal(
                "profile_path_invalid",
                format!("{id:?} is not a profile id"),
            ));
        }
        let dir = self.root()?.join(id);
        refuse_link(&dir)?;
        if dir.exists() {
            self.contained(&dir)?;
        }
        Ok(dir)
    }

    /// Whether `path` (which exists) resolves inside `<userData>`: the last word on a link no check above saw.
    fn contained(&self, path: &Path) -> Result<(), Fault> {
        let (Ok(inside), Ok(base)) = (path.canonicalize(), self.user_data.canonicalize()) else {
            return Ok(());
        };
        if inside.starts_with(&base) {
            Ok(())
        } else {
            Err(refusal(
                "profile_path_invalid",
                format!("{} leaves the app's folder", path.display()),
            ))
        }
    }

    fn read<T: DeserializeOwned>(&self, file: &Path) -> Result<Option<T>, Fault> {
        refuse_link(file)?;
        let text = match std::fs::read_to_string(file) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(Fault::new("io", format!("{}: {error}", file.display()))),
        };
        self.contained(file)?;
        // A damaged file is never written over: refusing keeps what it held for a person to repair.
        serde_json::from_str(text.trim_start_matches('\u{feff}'))
            .map(Some)
            .map_err(|error| refusal("profile_unreadable", format!("{}: {error}", file.display())))
    }

    fn put<T: Serialize>(&self, file: &Path, value: &T) -> Result<(), Fault> {
        let dir = file.parent().unwrap_or(file);
        refuse_link(file)?;
        crate::disk::tree::make_dirs(dir, 0o700)?;
        refuse_link(dir)?;
        self.contained(dir)?;
        let text = serde_json::to_string_pretty(value)
            .map_err(|error| Fault::new("internal", error.to_string()))?;
        (self.write)(file, text.as_bytes())
    }

    fn registry_file(&self) -> Result<PathBuf, Fault> {
        Ok(self.root()?.join(REGISTRY))
    }

    fn journal_file(&self) -> Result<PathBuf, Fault> {
        Ok(self.root()?.join(JOURNAL))
    }

    /// The registry, made on first use (the migration of a single-profile computer).
    fn registry(&self) -> Result<Registry, Fault> {
        let file = self.registry_file()?;
        if let Some(registry) = self.read::<Registry>(&file)? {
            return checked(registry);
        }
        let registry = self.adopt()?;
        self.put(&file, &registry)?;
        Ok(registry)
    }

    /// A registry for a computer without one: `default`, plus any profile folder already there (a registry lost while
    /// its profiles' folders stayed), so no profile's projects are forgotten.
    fn adopt(&self) -> Result<Registry, Fault> {
        let now = now_ms();
        let mut profiles = vec![Profile {
            id: DEFAULT_ID.to_string(),
            name: String::new(),
            created_at: now,
        }];
        let root = self.root()?;
        if let Ok(entries) = std::fs::read_dir(&root) {
            let mut found: Vec<String> = entries
                .filter_map(Result::ok)
                .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                .filter_map(|entry| entry.file_name().to_str().map(str::to_owned))
                .filter(|id| valid_id(id) && id != DEFAULT_ID)
                .collect();
            found.sort();
            for id in found.into_iter().take(MAX_PROFILES - 1) {
                profiles.push(Profile {
                    name: id.clone(),
                    id,
                    created_at: now,
                });
            }
        }
        Ok(Registry {
            version: VERSION,
            active: DEFAULT_ID.to_string(),
            profiles,
        })
    }

    fn projects(&self, id: &str) -> Result<Vec<OwnedProject>, Fault> {
        let file = self.profile_dir(id)?.join(PROJECTS);
        Ok(self
            .read::<ProjectsFile>(&file)?
            .map(|file| file.projects)
            .unwrap_or_default())
    }

    fn put_projects(&self, id: &str, projects: Vec<OwnedProject>) -> Result<(), Fault> {
        let file = self.profile_dir(id)?.join(PROJECTS);
        self.put(
            &file,
            &ProjectsFile {
                version: VERSION,
                projects,
            },
        )
    }

    /// Finishes (`committed`) or undoes (`prepared`) a transfer a cut-off run left, then drops its journal.
    fn recover(&self, registry: &Registry) -> Result<(), Fault> {
        let file = self.journal_file()?;
        let Some(journal) = self.read::<Journal>(&file)? else {
            return Ok(());
        };
        let known =
            |id: &str| valid_id(id) && registry.profiles.iter().any(|profile| profile.id == id);
        let (keep, drop) = match journal.phase {
            Phase::Prepared => (&journal.from, &journal.to),
            Phase::Committed => (&journal.to, &journal.from),
        };
        // The side the phase keeps; if a hand edit took that profile away, the other one, so the project still has
        // exactly one owner.
        let (keep, drop) = match (known(keep), known(drop)) {
            (true, _) => (keep, drop),
            (false, true) => (drop, keep),
            (false, false) => {
                return Err(refusal(
                    "profile_unreadable",
                    format!("{} names no profile", file.display()),
                ));
            }
        };
        self.settle(keep, drop, &journal.record, known(drop))?;
        remove(&file)
    }

    /// `record` owned by `keep` only: added there if missing, taken out of `drop`.
    fn settle(
        &self,
        keep: &str,
        drop: &str,
        record: &OwnedProject,
        drop_known: bool,
    ) -> Result<(), Fault> {
        let wanted = key(&record.path);
        let kept = self.projects(keep)?;
        if !kept.iter().any(|entry| key(&entry.path) == wanted) {
            let mut next = kept;
            next.push(record.clone());
            self.put_projects(keep, next)?;
        }
        if drop_known {
            let dropped = self.projects(drop)?;
            if dropped.iter().any(|entry| key(&entry.path) == wanted) {
                self.put_projects(
                    drop,
                    dropped
                        .into_iter()
                        .filter(|entry| key(&entry.path) != wanted)
                        .collect(),
                )?;
            }
        }
        Ok(())
    }

    /// Every listed project's owner, by folder key; the first profile in the registry's order wins a folder two
    /// files name (only a hand edit makes one).
    fn owners(&self, registry: &Registry) -> Result<BTreeMap<String, String>, Fault> {
        let mut owners = BTreeMap::new();
        for profile in &registry.profiles {
            for project in self.projects(&profile.id)? {
                owners
                    .entry(key(&project.path))
                    .or_insert_with(|| profile.id.clone());
            }
        }
        Ok(owners)
    }

    fn state_of(&self, registry: &Registry) -> Result<State, Fault> {
        let mut profiles = Vec::with_capacity(registry.profiles.len());
        for profile in &registry.profiles {
            profiles.push(ProfileState {
                id: profile.id.clone(),
                name: profile.name.clone(),
                created_at: profile.created_at,
                projects: self
                    .projects(&profile.id)?
                    .into_iter()
                    .map(|project| project.path)
                    .collect(),
            });
        }
        Ok(State {
            active: registry.active.clone(),
            profiles,
        })
    }

    /// Opens the registry (making it on first use) and settles a cut-off transfer: every operation starts here.
    fn open(&self) -> Result<Registry, Fault> {
        let registry = self.registry()?;
        self.recover(&registry)?;
        Ok(registry)
    }

    /// Folders outside the active profile, including its siblings' registered worktrees.
    /// A catalog read must never claim an unregistered project.
    pub(crate) fn foreign_folders(&self) -> Result<Vec<PathBuf>, Fault> {
        let _guard = lock();
        let registry = self.open()?;
        let mut folders = Vec::new();
        for profile in &registry.profiles {
            if profile.id == registry.active {
                continue;
            }
            for project in self.projects(&profile.id)? {
                folders.push(PathBuf::from(key(&project.path)));
                folders.extend(
                    project
                        .worktrees
                        .iter()
                        .map(|path| PathBuf::from(key(path))),
                );
            }
        }
        Ok(folders)
    }

    pub fn state(&self) -> Result<State, Fault> {
        let _guard = lock();
        let registry = self.open()?;
        self.state_of(&registry)
    }

    /// The sidebar's list seen from the active profile: who owns each listed project (one nobody owns yet becomes the
    /// active profile's), and each worktree folder named with its project.
    pub fn view(
        &self,
        paths: &[String],
        worktrees: &BTreeMap<String, String>,
    ) -> Result<View, Fault> {
        let _guard = lock();
        let registry = self.open()?;
        let owners = self.owners(&registry)?;
        let mut cut: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (cwd, project) in worktrees {
            if valid_project(cwd) {
                cut.entry(key(project)).or_default().insert(cwd.clone());
            }
        }
        let mut mine = self.projects(&registry.active)?;
        let before = mine.clone();
        real_paths(&mut mine);
        let mut foreign = Vec::new();
        let mut seen = BTreeSet::new();
        for path in paths.iter().filter(|path| valid_project(path)) {
            let wanted = key(path);
            if !seen.insert(wanted.clone()) {
                continue;
            }
            let folders: Vec<String> = cut
                .get(&wanted)
                .map(|set| set.iter().cloned().collect())
                .unwrap_or_default();
            match owners.get(&wanted) {
                Some(owner) if *owner != registry.active => foreign.push(path.clone()),
                Some(_) => {
                    if let Some(entry) = mine.iter_mut().find(|entry| key(&entry.path) == wanted) {
                        let mut all: BTreeSet<String> = entry.worktrees.iter().cloned().collect();
                        all.extend(folders);
                        entry.worktrees = all.into_iter().collect();
                    }
                }
                None => mine.push(OwnedProject {
                    path: path.clone(),
                    claimed_at: now_ms(),
                    worktrees: folders,
                }),
            }
        }
        if mine != before {
            self.put_projects(&registry.active, mine)?;
        }
        Ok(View {
            active: registry.active,
            foreign,
        })
    }

    /// Lets go of the projects at `paths`, which left the sidebar list, so an emptied profile can be deleted and the
    /// folder listed again goes to the profile active then. `Release::Active` checks every path before it writes:
    /// one another profile owns refuses the whole call.
    pub fn release(&self, paths: &[String], scope: Release) -> Result<Released, Fault> {
        let _guard = lock();
        let registry = self.open()?;
        let wanted: BTreeSet<String> = paths
            .iter()
            .filter(|path| valid_project(path))
            .map(|path| key(path))
            .collect();
        if scope == Release::Active {
            let owners = self.owners(&registry)?;
            if let Some(path) = paths.iter().find(|path| {
                owners
                    .get(&key(path))
                    .is_some_and(|owner| *owner != registry.active)
            }) {
                return Err(refusal(
                    "profile_project_foreign",
                    format!("{path:?} belongs to another profile"),
                ));
            }
        }
        let mut released = Vec::new();
        for profile in &registry.profiles {
            if scope == Release::Active && profile.id != registry.active {
                continue;
            }
            let (gone, kept): (Vec<OwnedProject>, Vec<OwnedProject>) = self
                .projects(&profile.id)?
                .into_iter()
                .partition(|entry| wanted.contains(&key(&entry.path)));
            if !gone.is_empty() {
                self.put_projects(&profile.id, kept)?;
                released.extend(gone.into_iter().map(|entry| entry.path));
            }
        }
        Ok(Released {
            state: self.state_of(&registry)?,
            released,
        })
    }

    fn put_registry(&self, registry: &Registry) -> Result<(), Fault> {
        self.put(&self.registry_file()?, registry)
    }

    fn find<'r>(registry: &'r Registry, id: &str) -> Result<&'r Profile, Fault> {
        registry
            .profiles
            .iter()
            .find(|profile| profile.id == id)
            .ok_or_else(|| refusal("profile_not_found", format!("No profile {id:?}")))
    }

    fn name_taken(registry: &Registry, name: &str, except: Option<&str>) -> Result<(), Fault> {
        let folded = name.to_lowercase();
        if registry.profiles.iter().any(|profile| {
            Some(profile.id.as_str()) != except && profile.name.to_lowercase() == folded
        }) {
            return Err(refusal(
                "profile_name_taken",
                format!("A profile is already named {name:?}"),
            ));
        }
        Ok(())
    }

    pub fn create(&self, name: &str) -> Result<(State, String), Fault> {
        let _guard = lock();
        let mut registry = self.open()?;
        let name = valid_name(name)?;
        Self::name_taken(&registry, &name, None)?;
        if registry.profiles.len() >= MAX_PROFILES {
            return Err(refusal(
                "profile_limit",
                format!("At most {MAX_PROFILES} profiles"),
            ));
        }
        let id = self.fresh_id(&registry)?;
        self.put_projects(&id, Vec::new())?;
        registry.profiles.push(Profile {
            id: id.clone(),
            name,
            created_at: now_ms(),
        });
        self.put_registry(&registry)?;
        Ok((self.state_of(&registry)?, id))
    }

    /// `p-` and ten hex digits from the system's random source, unused by any profile or leftover folder.
    fn fresh_id(&self, registry: &Registry) -> Result<String, Fault> {
        for _ in 0..8 {
            let mut bytes = [0u8; 5];
            crate::sys::random(&mut bytes).map_err(|error| Fault::new("io", error.to_string()))?;
            let id = format!(
                "p-{}",
                bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
            );
            let taken = registry.profiles.iter().any(|profile| profile.id == id)
                || std::fs::symlink_metadata(self.root()?.join(&id)).is_ok();
            if !taken {
                return Ok(id);
            }
        }
        Err(Fault::new("internal", "No free profile id"))
    }

    pub fn rename(&self, id: &str, name: &str) -> Result<State, Fault> {
        let _guard = lock();
        let mut registry = self.open()?;
        Self::find(&registry, id)?;
        let name = valid_name(name)?;
        Self::name_taken(&registry, &name, Some(id))?;
        if let Some(profile) = registry
            .profiles
            .iter_mut()
            .find(|profile| profile.id == id)
        {
            profile.name = name;
        }
        self.put_registry(&registry)?;
        self.state_of(&registry)
    }

    pub fn switch(&self, id: &str) -> Result<State, Fault> {
        let _guard = lock();
        let mut registry = self.open()?;
        Self::find(&registry, id)?;
        if registry.active != id {
            registry.active = id.to_string();
            self.put_registry(&registry)?;
        }
        self.state_of(&registry)
    }

    /// Deletes a profile and its folder for good. `confirm` must name it.
    pub fn delete(&self, id: &str, confirm: Option<&str>) -> Result<State, Fault> {
        let _guard = lock();
        let mut registry = self.open()?;
        Self::find(&registry, id)?;
        if confirm != Some(id) {
            return Err(refusal(
                "profile_confirm_required",
                format!("Deleting {id:?} needs its confirmation"),
            ));
        }
        if id == DEFAULT_ID || id == registry.active || registry.profiles.len() <= 1 {
            return Err(refusal(
                "profile_protected",
                format!("{id:?} is the active, default or last profile"),
            ));
        }
        if !self.projects(id)?.is_empty() {
            return Err(refusal(
                "profile_not_empty",
                format!("{id:?} still owns projects: move or remove them first"),
            ));
        }
        let dir = self.profile_dir(id)?;
        if dir.exists() {
            self.contained(&dir)?;
            std::fs::remove_dir_all(&dir)
                .map_err(|error| Fault::new("io", format!("{}: {error}", dir.display())))?;
        }
        registry.profiles.retain(|profile| profile.id != id);
        self.put_registry(&registry)?;
        self.state_of(&registry)
    }

    /// Moves the project at `path` from `from` to `to`, with its worktree folders (`worktrees` adds the ones the
    /// sidebar names now). `from` must still own it: a page that read an older list is refused, never obeyed.
    pub fn transfer(
        &self,
        path: &str,
        from: &str,
        to: &str,
        worktrees: &[String],
    ) -> Result<Transferred, Fault> {
        let _guard = lock();
        let registry = self.open()?;
        Self::find(&registry, from)?;
        Self::find(&registry, to)?;
        if from == to {
            return Err(refusal(
                "profile_stale",
                "The project already belongs to that profile",
            ));
        }
        if !valid_project(path) {
            return Err(refusal(
                "profile_path_invalid",
                format!("{path:?} is not a project folder"),
            ));
        }
        let wanted = key(path);
        let source = self.projects(from)?;
        let Some(record) = source
            .iter()
            .find(|entry| key(&entry.path) == wanted)
            .cloned()
        else {
            return Err(refusal(
                "profile_stale",
                format!("{path:?} no longer belongs to {from:?}"),
            ));
        };
        let target = self.projects(to)?;
        if target.iter().any(|entry| key(&entry.path) == wanted) {
            return Err(refusal(
                "profile_project_conflict",
                format!("{to:?} already has a project at {path:?}"),
            ));
        }
        let name = base_name(path);
        let same_name = target
            .iter()
            .filter(|entry| base_name(&entry.path) == name)
            .map(|entry| entry.path.clone())
            .collect();
        let mut record = record;
        let mut all: BTreeSet<String> = record.worktrees.iter().cloned().collect();
        all.extend(worktrees.iter().filter(|cwd| valid_project(cwd)).cloned());
        record.worktrees = all.into_iter().collect();
        let mut journal = Journal {
            version: VERSION,
            phase: Phase::Prepared,
            from: from.to_string(),
            to: to.to_string(),
            record: record.clone(),
        };
        let journal_file = self.journal_file()?;
        if let Err(fault) = self.put(&journal_file, &journal) {
            let _ = remove(&journal_file);
            return Err(fault);
        }
        let mut next = target;
        next.push(record);
        let staged = self.put_projects(to, next).and_then(|()| {
            journal.phase = Phase::Committed;
            self.put(&journal_file, &journal)
        });
        if let Err(fault) = staged {
            // Undo: the project stays with its source only. A rollback that cannot write either leaves the journal
            // (`prepared`), which the next operation finishes undoing.
            journal.phase = Phase::Prepared;
            if self.settle(from, to, &journal.record, true).is_ok() {
                let _ = remove(&journal_file);
            }
            return Err(fault);
        }
        // Committed: the source lets go. A write that fails here leaves the journal, which the next operation
        // finishes before it reads anything.
        self.settle(to, from, &journal.record, true)?;
        let _ = remove(&journal_file);
        Ok(Transferred {
            state: self.state_of(&registry)?,
            same_name,
        })
    }
}

fn remove(file: &Path) -> Result<(), Fault> {
    match std::fs::remove_file(file) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(Fault::new("io", format!("{}: {error}", file.display()))),
    }
}

/// A registry read back must name valid, distinct ids and an active one among them.
fn checked(registry: Registry) -> Result<Registry, Fault> {
    let mut ids = BTreeSet::new();
    let sound = !registry.profiles.is_empty()
        && registry.profiles.len() <= MAX_PROFILES
        && registry
            .profiles
            .iter()
            .all(|profile| valid_id(&profile.id) && ids.insert(profile.id.as_str()))
        && ids.contains(registry.active.as_str());
    if sound {
        Ok(registry)
    } else {
        Err(refusal(
            "profile_unreadable",
            "The profile registry is damaged",
        ))
    }
}
