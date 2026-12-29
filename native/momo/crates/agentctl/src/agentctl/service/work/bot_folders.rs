//! Only the owning computer ever interprets a bot's path. A delete confirmation binds both
//! the registered path and the directory object, so reusing a name cannot reuse a confirmation.
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::super::AgentControl;
use super::super::fail::{Fail, R, fail};
use super::super::host::{BotFolderClaim, canonical_local_path_key};
use super::bots::new_id;
use crate::agentctl::journal::bots::{BotRecord, Bots, legacy_slug, slug};
use crate::fs::disk::{directory_identity, linked};
use crate::paths::{nfc, real_bots_root};
use crate::sys::move_launcher_exclusive;

fn problem(error: impl ToString) -> Fail {
    Fail::Tool(error.to_string())
}

fn key(path: &str) -> String {
    let key = nfc(&canonical_local_path_key(path));
    if cfg!(target_os = "macos") || cfg!(windows) {
        key.to_lowercase()
    } else {
        key
    }
}

fn overlaps(a: &str, b: &str) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    let (a, b) = (key(a), key(b));
    Path::new(&a).starts_with(&b) || Path::new(&b).starts_with(&a)
}

pub(super) fn uses(path: &str, folder: &str) -> bool {
    !path.is_empty() && !folder.is_empty() && Path::new(&key(path)).starts_with(key(folder))
}

/// A move owns both its names until it commits, even when one directory does not exist.
pub(super) fn claimed(bots: &Bots, path: &str, except: Option<&str>) -> bool {
    bots.all().iter().any(|bot| {
        Some(bot.id.as_str()) != except
            && (overlaps(path, &bot.folder)
                || bot
                    .moving
                    .as_ref()
                    .is_some_and(|mv| overlaps(path, &mv.from) || overlaps(path, &mv.to))
                || bot
                    .workers
                    .iter()
                    .any(|worker| worker.device.is_none() && uses(&worker.cwd, path))
                || bot.skill_projects.iter().any(|project| uses(project, path)))
    })
}

/// Compete for the same names on creation and reconciliation. A case-only variant of this
/// directory is available if it really is the same entry, never if it is a link or a second tree.
pub(super) fn available(
    root: &Path,
    bots: &Bots,
    name: &str,
    source: Option<&BotRecord>,
) -> R<PathBuf> {
    let base = slug(name);
    let except = source.map(|bot| bot.id.as_str());
    if bots.all().iter().any(|bot| {
        let root = root.to_string_lossy();
        Some(bot.id.as_str()) != except
            && (uses(&root, &bot.folder)
                || bot
                    .moving
                    .as_ref()
                    .is_some_and(|mv| uses(&root, &mv.from) || uses(&root, &mv.to)))
    }) {
        return fail("Another bot owns the bots folder.");
    }
    let mut names = HashSet::new();
    match fs::read_dir(root) {
        Ok(entries) => {
            for entry in entries {
                let entry = entry.map_err(problem)?;
                if let Some(bot) = source
                    && entry.path() == Path::new(&bot.folder)
                {
                    continue;
                }
                names.insert(nfc(&entry.file_name().to_string_lossy()).to_lowercase());
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(problem(e)),
    }
    for index in 1u64.. {
        let name = if index == 1 {
            base.clone()
        } else {
            format!("{base}-{index}")
        };
        let candidate = root.join(&name);
        let text = candidate.to_string_lossy();
        if claimed(bots, &text, except) {
            continue;
        }
        if let Some(bot) = source
            && (candidate == Path::new(&bot.folder)
                || same_directory(Path::new(&bot.folder), &candidate))
        {
            return Ok(candidate);
        }
        if names.contains(&name.to_lowercase()) {
            continue;
        }
        match candidate.symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(candidate),
            Err(e) => return Err(problem(e)),
            Ok(_) => {}
        }
    }
    fail("No bot folder name available.")
}

pub(super) fn same_directory(a: &Path, b: &Path) -> bool {
    let (Ok(left), Ok(right)) = (a.symlink_metadata(), b.symlink_metadata()) else {
        return false;
    };
    left.is_dir()
        && right.is_dir()
        && !linked(&left)
        && !linked(&right)
        && crate::fs::disk::same_entry(&left, &right, &a.to_string_lossy(), &b.to_string_lossy())
}

/// Check lexical containment before consulting the filesystem. A canonical path alone would
/// turn a custom alias, junction or '..' traversal into authority to delete a project.
fn direct(root: &Path, path: &Path) -> bool {
    root.is_absolute()
        && path.is_absolute()
        && !path
            .components()
            .any(|part| matches!(part, Component::ParentDir))
        && path.file_name().is_some()
        && path.parent().is_some_and(|p| {
            (root == p || (crate::paths::holds(root, p) && crate::paths::holds(p, root)))
                && same_directory(root, p)
        })
}

/// Before the registry recorded the owner's custom choice, Momo generated a slug, optionally
/// suffixed with a number. Do not claim an unrelated project just because it lives under bots/.
/// A previous rename may also have left a folder with an entirely different name.
fn legacy_managed(bot: &BotRecord, path: &Path) -> bool {
    if bot.folder_identity.is_some() || bot.creation_receipt.is_some() || bot.peer_create.is_some()
    {
        return true;
    }
    let Some(leaf) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let leaf = nfc(leaf).to_lowercase();
    let matches_base = |base: &str| {
        leaf == base
            || leaf
                .strip_prefix(base)
                .and_then(|rest| rest.strip_prefix('-'))
                .is_some_and(|n| {
                    n.parse::<u64>()
                        .is_ok_and(|number| number >= 2 && n == number.to_string())
                })
    };
    let generated =
        |name: &str| matches_base(&slug(name).to_lowercase()) || matches_base(&legacy_slug(name));
    let named = generated(&bot.name) || bot.renamed_from.as_deref().is_some_and(generated);
    // Old custom folders could also receive a seeded SOUL.md. A matching name
    // and a bot note never make a checkout or a mixed project disposable.
    match legacy_contents(path, &mut Vec::new()) {
        Ok(Legacy::Empty) => named || bot.renamed_from.is_some(),
        Ok(Legacy::Notes) => true,
        Ok(Legacy::BotFiles) => named,
        Ok(Legacy::Unknown) | Err(_) => false,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Folder {
    pub path: String,
    pub identity: String,
}

impl Folder {
    fn read(root: &Path, path: &Path) -> Option<Self> {
        if !direct(root, path)
            || real_bots_root(root).is_err()
            || crate::paths::bot_folder_through_link(root, path)
        {
            return None;
        }
        let identity = directory_identity(path).ok()?;
        let real = path.canonicalize().ok()?;
        if real.parent()? != root.canonicalize().ok()? {
            return None;
        }
        Some(Self {
            path: path.to_str()?.to_owned(),
            identity,
        })
    }

    /// Remember an ambiguous legacy project before a new display name could match it.
    pub fn unrecognized(root: &Path, bot: &BotRecord) -> bool {
        let path = Path::new(&bot.folder);
        bot.managed_folder.is_none()
            && Self::read(root, path).is_some()
            && !legacy_managed(bot, path)
    }

    pub fn owned(root: &Path, bot: &BotRecord, bots: &Bots) -> Option<Self> {
        if !bots.can_reconcile()
            || bot.managed_folder == Some(false)
            || claimed(bots, &bot.folder, Some(&bot.id))
        {
            return None;
        }
        let path = Path::new(&bot.folder);
        let folder = Self::read(root, path)?;
        if bot.managed_folder.is_none() && !legacy_managed(bot, path) {
            return None;
        }
        if bot
            .folder_identity
            .as_ref()
            .is_some_and(|expected| *expected != folder.identity)
            || Receipts::load(bots)
                .ok()?
                .protected
                .contains(&folder.identity)
        {
            return None;
        }
        Some(folder)
    }

    fn unchanged(&self, root: &Path) -> bool {
        Self::read(root, Path::new(&self.path)).as_ref() == Some(self)
    }

    /// A random-looking name alone proves nothing. Only an identity in the profile's receipt
    /// file authorizes recursive removal, and only after the bot has left the registry.
    fn purge(&self, root: &Path) -> Result<(), String> {
        if !self.unchanged(root) {
            return Err(format!("The folder {} changed", self.path));
        }
        let staged = root.join(staging_name(&self.identity));
        if Path::new(&self.path) != staged {
            move_launcher_exclusive(Path::new(&self.path), &staged).map_err(|e| e.to_string())?;
        }
        if Self::read(root, &staged).is_none_or(|folder| folder.identity != self.identity) {
            return Err(format!(
                "The folder {} changed before removal",
                staged.display()
            ));
        }
        crate::disk::tree::remove(&staged, true, &crate::server::Scope::detached())
            .map_err(|e| e.message)
    }
}

fn staging_name(identity: &str) -> String {
    format!(".momo-delete-{}", crate::sha256_hex(identity.as_bytes()))
}

/// Keyed by directory identity. The original leaf or its staged name must also match.
/// Explicit custom choices inside the root remain protected after unregistering.
#[derive(Default, Serialize, Deserialize)]
struct Receipts {
    pending: BTreeMap<String, String>,
    protected: HashSet<String>,
}

impl Receipts {
    fn file(bots: &Bots) -> Option<PathBuf> {
        Some(bots.profile()?.join("bot-folder-cleanup.json"))
    }

    fn load(bots: &Bots) -> R<Self> {
        let Some(file) = Self::file(bots) else {
            return Ok(Self::default());
        };
        match file.symlink_metadata() {
            Ok(meta) if meta.is_file() && !linked(&meta) => {
                serde_json::from_slice(&fs::read(file).map_err(problem)?).map_err(problem)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            _ => fail("Cannot verify bot folder cleanup records."),
        }
    }

    fn save(&self, bots: &Bots) -> R<()> {
        if let Some(file) = Self::file(bots) {
            // Only an accepted confirmation can grant deletion rights. Do not queue a
            // rejected proposal for a later disk-full retry.
            crate::disk::saves::SAVES
                .commit(&file, &serde_json::to_vec(self).map_err(problem)?, 0o600)
                .map_err(|fault| problem(fault.message))?;
        }
        Ok(())
    }

    fn confirms(&self, folder: &Folder) -> bool {
        self.pending.get(&folder.identity).is_some_and(|original| {
            let original = nfc(original);
            let current = nfc(&folder.path);
            original == current
                || (cfg!(any(windows, target_os = "macos"))
                    && original.to_lowercase() == current.to_lowercase())
                || Path::new(&folder.path)
                    .file_name()
                    .is_some_and(|leaf| leaf == staging_name(&folder.identity).as_str())
        })
    }
}

impl AgentControl {
    fn integration(root: &Path, bot: &BotRecord, bots: &Bots) -> Option<PathBuf> {
        if bot.moving.is_some()
            || bot.id.trim().is_empty()
            || bot.id != bot.id.trim()
            || bots.all().iter().filter(|other| other.id == bot.id).count() != 1
        {
            return None;
        }
        let folder = Folder::owned(root, bot, bots)?;
        let home = Path::new(&folder.path);
        let path = home.join("integration");
        let checkout = Folder::read(home, &path)?;
        // A second registration can still own either directory under its previous name.
        if bots.all().iter().any(|other| {
            other.folder_identity.as_ref().is_some_and(|id| {
                *id == checkout.identity || (other.id != bot.id && *id == folder.identity)
            })
        }) {
            return None;
        }
        let receipts = Receipts::load(bots).ok()?;
        if receipts.protected.contains(&checkout.identity)
            || receipts.pending.contains_key(&checkout.identity)
            || receipts.pending.contains_key(&folder.identity)
        {
            return None;
        }
        (folder.unchanged(root) && checkout.unchanged(home)).then_some(path)
    }

    /// Only a managed bot's direct integration checkout can host reclaimable build output.
    /// The bot folder itself is never a candidate. A move defers the scan.
    pub fn integration_folders(&self) -> Vec<PathBuf> {
        let (Some(root), Ok(_guard)) = (self.bots_root.as_deref(), self.bot_moves.try_read())
        else {
            return Vec::new();
        };
        let bots = self.bots();
        bots.all()
            .iter()
            .filter_map(|bot| Self::integration(root, bot, &bots))
            .collect()
    }

    /// Recheck registration and block bot moves through the caller's final checkout and
    /// artifact checks. The caller still has to verify the checkout's directory identity.
    pub fn hold_integration(&self, path: &Path) -> Option<tokio::sync::RwLockReadGuard<'_, ()>> {
        let guard = self.bot_moves.try_read().ok()?;
        let root = self.bots_root.as_deref()?;
        let parent = path.parent()?;
        let bots = self.bots();
        let bot = bots
            .all()
            .iter()
            .find(|bot| Path::new(&bot.folder) == parent)?;
        let checkout = Self::integration(root, bot, &bots)?;
        (checkout.as_os_str() == path.as_os_str()).then_some(guard)
    }

    pub(super) async fn sweep_once(&self) -> bool {
        if std::mem::replace(&mut self.bots().folders_checked, true) {
            return false;
        }
        if !self.sweep_bot_folders().await {
            self.bots().folders_checked = false;
            return false;
        }
        true
    }

    /// Only for a failed creation, under the registry lock, before any chat can
    /// start. A custom folder, even one just created by create_dir_all, stays.
    pub(super) fn discard_unpublished(&self, bots: &Bots, bot: &BotRecord) {
        let (Some(root), Some(identity), Some(true)) = (
            self.bots_root.as_deref(),
            bot.folder_identity.as_ref(),
            bot.managed_folder,
        ) else {
            return;
        };
        let folder = Folder {
            path: bot.folder.clone(),
            identity: identity.clone(),
        };
        let guard = crate::disk::Removing::begin(Path::new(&folder.path));
        if guard.is_none()
            || !folder.unchanged(root)
            || claimed(bots, &folder.path, None)
            || claimed(
                bots,
                &root.join(staging_name(identity)).to_string_lossy(),
                None,
            )
            || self
                .host
                .state()
                .tabs
                .iter()
                .any(|tab| tab.device.is_none() && uses(&tab.cwd, &folder.path))
        {
            eprintln!(
                "[bots] kept {} after a failed creation because ownership changed",
                folder.path
            );
            return;
        }
        if let Err(error) = folder.purge(root) {
            eprintln!(
                "[bots] cleanup of an incomplete bot at {} failed: {error}",
                folder.path
            );
            if let Err(error) = Receipts::load(bots).and_then(|mut receipts| {
                receipts.pending.insert(folder.identity, folder.path);
                receipts.save(bots)
            }) {
                eprintln!("[bots] could not queue cleanup: {}", error.message());
            }
        }
    }

    /// The registry lock also protects creation, including a custom choice of a missing folder.
    /// Never unlink anything until the registry no longer names it, durably.
    pub(super) async fn unregister_bot(
        &self,
        bot: &BotRecord,
        delete: Option<&Folder>,
        tabs: Option<BotFolderClaim>,
    ) -> R<()> {
        let Some(root) = self.bots_root.as_deref() else {
            let mut bots = self.bots();
            self.remove_bot_config(&bot.id)?;
            bots.remove(&bot.id).map_err(problem)?;
            return Ok(());
        };
        {
            let mut bots = self.bots();
            let Some(current) = bots
                .find(&bot.id)
                .filter(|b| b.id == bot.id && b.folder == bot.folder)
            else {
                return fail("The bot changed. Open the confirmation again.");
            };
            if delete.is_some() && Folder::owned(root, current, &bots).as_ref() != delete {
                return fail("The folder changed. Open the confirmation again.");
            }
            self.remove_bot_config(&bot.id)?;
            let folder = Folder::read(root, Path::new(&bot.folder)).or_else(|| {
                // A custom folder (or an alias to it) can be *inside* another bot.
                // Protect the entire managed child so deleting the custom registration
                // first cannot grant permission to remove its contents later.
                if delete.is_some() {
                    return None;
                }
                let real = Path::new(&bot.folder).canonicalize().ok()?;
                let relative = real.strip_prefix(root.canonicalize().ok()?).ok()?;
                let Component::Normal(child) = relative.components().next()? else {
                    return None;
                };
                Folder::read(root, &root.join(child))
            });
            if let Some(folder) = folder {
                let mut receipts = Receipts::load(&bots)?;
                if delete == Some(&folder) {
                    receipts.protected.remove(&folder.identity);
                    receipts.pending.insert(folder.identity, folder.path);
                } else {
                    receipts.pending.remove(&folder.identity);
                    receipts.protected.insert(folder.identity);
                }
                receipts.save(&bots)?;
            }
            if let Err(error) = bots.remove(&bot.id) {
                // An unsuccessful unregister never transfers ownership to the sweeper.
                if let Some(folder) = delete {
                    let mut receipts = Receipts::load(&bots)?;
                    receipts.pending.remove(&folder.identity);
                    receipts.save(&bots)?;
                }
                return Err(problem(error));
            }
        }
        if let Some(folder) = delete {
            self.purge_retired(root, folder, tabs).await;
        }
        Ok(())
    }

    pub(super) async fn claim_idle(&self, path: &str) -> R<Option<BotFolderClaim>> {
        let claim = self.host.claim_bot_folders(path, None).await?;
        self.host
            .ask::<()>("bots.folderIdle", json!({"folder":path}))
            .await?;
        Ok(claim)
    }

    async fn purge_retired(&self, root: &Path, folder: &Folder, tabs: Option<BotFolderClaim>) {
        let control = self.clone();
        let root = root.to_owned();
        let folder = folder.clone();
        let result = crate::server::on_pool(
            move || {
                // The blocking purge can outlive the request.
                let _tabs = tabs;
                let bots = control.bots();
                if !bots.can_reconcile()
                    || claimed(&bots, &folder.path, None)
                    || claimed(
                        &bots,
                        &root.join(staging_name(&folder.identity)).to_string_lossy(),
                        None,
                    )
                    || (bots.profile().is_some()
                        && !Receipts::load(&bots).is_ok_and(|receipts| {
                            receipts.confirms(&folder)
                                && !receipts.protected.contains(&folder.identity)
                        }))
                {
                    eprintln!(
                        "[bots] kept {} because its cleanup receipt or ownership changed",
                        folder.path
                    );
                    return;
                }
                if let Err(error) = folder.purge(&root) {
                    eprintln!(
                        "[bots] cleanup of {} deferred until next launch: {error}",
                        folder.path
                    );
                    return;
                }
                let saved = Receipts::load(&bots).and_then(|mut receipts| {
                    receipts.pending.remove(&folder.identity);
                    receipts.save(&bots)
                });
                if let Err(error) = saved {
                    eprintln!(
                        "[bots] could not clear cleanup receipt: {}",
                        error.message()
                    );
                }
            },
            "Bot folder cleanup panicked",
        )
        .await;
        if let Err(error) = result {
            eprintln!("[bots] deferred cleanup: {}", error.message);
        }
    }
}

enum Legacy {
    Empty,
    Notes,
    // A registered bot can own these. An unregistered folder with them stays put.
    BotFiles,
    Unknown,
}

/// Look only at direct entries. A historical deletion explicitly promised to
/// keep the notes. Preserve them outside the active namespace, reversibly.
fn legacy_contents(dir: &Path, metadata: &mut Vec<PathBuf>) -> io::Result<Legacy> {
    let mut notes = 0;
    let mut data = false;
    let mut media = false;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let meta = path.symlink_metadata()?;
        let name = entry.file_name();
        if linked(&meta) {
            return Ok(Legacy::Unknown);
        }
        match name.to_str() {
            Some(".DS_Store" | "Thumbs.db" | "desktop.ini") if meta.is_file() => {
                metadata.push(path)
            }
            Some("SOUL.md" | "MEMORY.md") if meta.is_file() => notes += 1,
            Some("memory" | crate::paths::BOT_SKILLS) if meta.is_dir() => data = true,
            Some("attachments" | "preview" | "previews" | ".omp") if meta.is_dir() => media = true,
            _ => return Ok(Legacy::Unknown),
        }
    }
    Ok(match (notes, data, media) {
        (0, false, false) => Legacy::Empty,
        (0, false, true) => Legacy::Unknown,
        (2, false, false) => Legacy::Notes,
        _ => Legacy::BotFiles,
    })
}

fn retire_legacy(root: &Path, folder: &Folder, profile: Option<&Path>) -> io::Result<()> {
    let dir = Path::new(&folder.path);
    if !folder.unchanged(root) {
        return Ok(());
    }
    let mut metadata = Vec::new();
    let notes = match legacy_contents(dir, &mut metadata)? {
        Legacy::Empty => false,
        Legacy::Notes => true,
        _ => return Ok(()),
    };
    if !folder.unchanged(root) {
        return Ok(());
    }
    if !notes {
        // Never recursively delete an "empty" tree. A late file must win.
        for path in metadata {
            let meta = path.symlink_metadata()?;
            if meta.is_file() && !linked(&meta) {
                crate::disk::tree::unlink(&path, &meta)?;
            }
        }
        return fs::remove_dir(dir);
    }
    let Some(profile) = profile else {
        return Ok(());
    };
    let recovery = profile.join("recovered-bots");
    match fs::create_dir(&recovery) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
        _ => {}
    }
    directory_identity(&recovery)?;
    let old = recovery.join(dir.file_name().expect("a verified direct child"));
    let destination = if old.symlink_metadata().is_ok() {
        recovery.join(new_id("bot"))
    } else {
        old
    };
    move_launcher_exclusive(dir, &destination)?;
    eprintln!(
        "[bots] preserved former bot files from {} in {}",
        dir.display(),
        destination.display()
    );
    Ok(())
}

impl AgentControl {
    /// Run on each owning host, even with zero bots. Do not interpret an unreadable registry,
    /// an unavailable session list or a failed host callback as permission to remove anything.
    pub(super) async fn sweep_bot_folders(&self) -> bool {
        let _move = self.bot_moves.write().await;
        if let Err(error) = self.sweep_unclaimed().await {
            eprintln!("[bots] skipped folder cleanup: {}", error.message());
            return false;
        }
        true
    }

    async fn sweep_unclaimed(&self) -> R<()> {
        let Some(root) = self.bots_root.as_deref() else {
            return Ok(());
        };
        if real_bots_root(root).is_err() || !self.bots().can_reconcile() {
            return Ok(());
        }
        let (receipts, mut candidates) = {
            let bots = self.bots();
            let receipts = Receipts::load(&bots)?;
            let protected = self.transfer_folders(&bots)?;
            let mut candidates = Vec::new();
            for entry in fs::read_dir(root).map_err(problem)? {
                let path = entry.map_err(problem)?.path();
                if !path
                    .symlink_metadata()
                    .is_ok_and(|meta| meta.is_dir() && !linked(&meta))
                    || claimed(&bots, &path.to_string_lossy(), None)
                    || protected
                        .iter()
                        .any(|p| overlaps(p, &path.to_string_lossy()))
                {
                    continue;
                }
                let Some(folder) = Folder::read(root, &path) else {
                    continue;
                };
                if !receipts.protected.contains(&folder.identity)
                    && (receipts.confirms(&folder)
                        || !path.file_name().is_some_and(|name| {
                            name.to_string_lossy().starts_with('.') || name == "recovered-bots"
                        }))
                {
                    candidates.push(folder);
                }
            }
            (receipts, candidates)
        };
        // Don't load the entire session index for an unregistered project or a bot
        // with skills. Recheck both identity and contents after the asynchronous asks.
        candidates.retain(|folder| {
            receipts.confirms(folder)
                || (folder.unchanged(root)
                    && matches!(
                        legacy_contents(Path::new(&folder.path), &mut Vec::new()),
                        Ok(Legacy::Empty | Legacy::Notes)
                    ))
        });
        if candidates.is_empty() {
            return Ok(());
        }
        let mut inactive = Vec::new();
        let mut references = self
            .host
            .stored(None, None)
            .await?
            .into_iter()
            .filter(|row| row.device.is_none())
            .map(|row| row.cwd)
            .collect::<Vec<_>>();
        if let Some(source) = self.schedule_source(None) {
            for mut schedule in source.schedules().await? {
                // Deletion disables a different project's routine that watched the bot.
                // Its disabled draft protects unknown folders, but it must not undo an
                // already confirmed deletion after a sharing violation on Windows.
                let paths = if schedule.draft.enabled {
                    &mut references
                } else {
                    &mut inactive
                };
                if let Some(watched) = super::bot_move::watch_path(&mut schedule.draft) {
                    paths.push(watched.clone());
                }
                paths.push(schedule.draft.cwd);
            }
        } else if self
            .bots()
            .schedules_file()
            .is_ok_and(|file| file.try_exists().unwrap_or(true))
        {
            return fail("This computer's schedules are still opening.");
        }
        for folder in candidates {
            let path = &folder.path;
            if references.iter().any(|cwd| uses(cwd, path))
                || (!receipts.confirms(&folder) && inactive.iter().any(|cwd| uses(cwd, path)))
                || self
                    .host
                    .state()
                    .tabs
                    .iter()
                    .any(|tab| tab.device.is_none() && uses(&tab.cwd, path))
                || claimed(&self.bots(), path, None)
            {
                continue;
            }
            let Some(_removing) = crate::disk::Removing::begin(Path::new(path)) else {
                continue;
            };
            // A handoff can register its destination after the index snapshot. The same
            // fence prevents any later arrival until the cleanup has finished.
            if crate::disk::arrived()
                .iter()
                .any(|cwd| uses(&cwd.to_string_lossy(), path))
            {
                continue;
            }
            let Ok(tabs) = self.claim_idle(path).await else {
                continue;
            };
            if receipts.confirms(&folder) {
                self.purge_retired(root, &folder, tabs.clone()).await;
            } else {
                let bots = self.bots();
                if bots.can_reconcile()
                    && !claimed(&bots, path, None)
                    && let Err(error) = retire_legacy(root, &folder, bots.profile())
                {
                    eprintln!("[bots] retained {path} during cleanup: {error}");
                }
            }
            // Reconciliation can immediately claim this name as its destination.
            if let Some(tabs) = tabs {
                tabs.send_replace(());
                tabs.closed().await;
            }
        }
        Ok(())
    }
}
