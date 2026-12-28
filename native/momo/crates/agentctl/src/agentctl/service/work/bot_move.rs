//! The owning host reconciles a managed folder with its bot name. A durable intent covers
//! the directory rename (including the intermediate spelling for a case-only change), the
//! chat journals and routines. A running turn defers the move. A handle or a failed preflight
//! leaves the bot where it is until a later launch. Custom folders never participate.
//! Migration from the legacy bots root uses the same transaction.

use super::super::fail::Fail;
use super::bot_folders::{self, Folder, same_directory};
use crate::fs::disk::directory_identity;
use crate::paths::nfc;
use crate::schedules::triggers::BotChange;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::super::AgentControl;
use super::super::fail::{R, fail};
use super::super::types::{Schedule, ScheduleEvent, ScheduleFrequency, ScheduleResultsTo};
use crate::agentctl::journal::bots::{BotRecord, FolderBindings, FolderMove, slug};

pub(super) fn within(path: &str, folder: &str) -> bool {
    crate::agentctl::bot_folder::inside(path, folder)
}

pub(super) fn rebased(path: &str, from: &str, to: &str) -> String {
    if !Path::new(path).has_root()
        || !within(path, from)
        || Path::new(path)
            .components()
            .any(|part| part == std::path::Component::ParentDir)
    {
        return path.to_owned();
    }
    let mut base = PathBuf::from(to);
    use crate::agentctl::bot_folder::system_spelling;
    for part in Path::new(system_spelling(path))
        .components()
        .skip(Path::new(system_spelling(from)).components().count())
    {
        base.push(part.as_os_str());
    }
    base.to_string_lossy().into_owned()
}

pub(super) fn watch_path(draft: &mut super::super::types::ScheduleDraft) -> Option<&mut String> {
    let ScheduleFrequency::Event { event, .. } = &mut draft.frequency else {
        return None;
    };
    match event.as_mut() {
        ScheduleEvent::Files { path }
        | ScheduleEvent::Git { repo: path, .. }
        | ScheduleEvent::Session {
            folder: Some(path), ..
        } => Some(path),
        _ => None,
    }
}

/// Why `folder` may not move, if it may not: it must sit inside the bots folder `root` with no link or junction on any
/// part of its path below `root`, and its real place must be the same path inside `root`'s real place, so no link on
/// the way leads the move into a project elsewhere.
fn unmovable(root: &Path, folder: &str) -> Option<String> {
    let path = Path::new(folder);
    let Some(rest) = path
        .strip_prefix(root)
        .ok()
        .filter(|rest| !rest.as_os_str().is_empty())
    else {
        return Some("it is not in the bots folder".to_owned());
    };
    let mut at = root.to_path_buf();
    for part in rest.components() {
        let std::path::Component::Normal(name) = part else {
            return Some("its path is not a plain one".to_owned());
        };
        at.push(name);
        match std::fs::symlink_metadata(&at) {
            Ok(meta) if crate::fs::disk::linked(&meta) => {
                return Some(format!("{} is a link to another folder", at.display()));
            }
            Ok(meta) if !meta.is_dir() => return Some(format!("{} is not a folder", at.display())),
            Ok(_) => {}
            Err(error) => return Some(format!("{} cannot be read: {error}", at.display())),
        }
    }
    match (std::fs::canonicalize(root), std::fs::canonicalize(path)) {
        (Ok(real_root), Ok(real))
            if real
                .strip_prefix(&real_root)
                .is_ok_and(|inside| inside == rest) =>
        {
            None
        }
        (Ok(_), Ok(real)) => Some(format!(
            "it leads to {}, outside the bots folder",
            real.display()
        )),
        _ => Some("its place cannot be read".to_owned()),
    }
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    /// Makes the next folder rename on this thread fail, as a folder something holds open fails on Windows.
    pub static FAIL_RENAME: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn rename_folder(from: &str, to: &str) -> std::io::Result<()> {
    #[cfg(any(test, feature = "test-support"))]
    if FAIL_RENAME.with(|fail| fail.replace(false)) {
        return Err(std::io::Error::other("the folder is in use"));
    }
    crate::sys::move_launcher_exclusive(Path::new(from), Path::new(to))
}

/// This name is recoverable from the intent even if the computer stops between the two renames.
fn intermediate(from: &str, to: &str, identity: &str) -> Option<PathBuf> {
    if from == to || nfc(from).to_lowercase() != nfc(to).to_lowercase() {
        return None;
    }
    Some(Path::new(from).with_file_name(format!(
        ".momo-moving-{}",
        crate::sha256_hex(identity.as_bytes())
    )))
}

fn move_directory(from: &str, to: &str, identity: &str) -> std::io::Result<()> {
    if directory_identity(Path::new(from))? != identity {
        return Err(std::io::Error::other("The bot folder changed"));
    }
    let Some(stage) = intermediate(from, to, identity) else {
        return rename_folder(from, to);
    };
    let temp = stage.to_string_lossy();
    rename_folder(from, &temp)?;
    if let Err(error) = rename_folder(&temp, to) {
        if let Err(restore) = rename_folder(&temp, from) {
            eprintln!("[bots] {from} preserved at {temp}: {restore}");
        }
        return Err(error);
    }
    Ok(())
}

/// A routine title with the bot's `old` name (`<old>: …`, after an optional `[agent] `) changed to `new`; None when it
/// is not one of the bot's own titles.
pub fn renamed_title(title: &str, old: &str, new: &str) -> Option<String> {
    let prefix = super::super::wrap::AGENT_SCHEDULE_PREFIX;
    let (mark, rest) = match title.strip_prefix(prefix) {
        Some(rest) => (prefix, rest),
        None => ("", title),
    };
    let after = rest.strip_prefix(old)?;
    after
        .starts_with(':')
        .then(|| format!("{mark}{new}{after}"))
}

impl AgentControl {
    /// The desktop writes session mutation events to logs/gui-runtime.jsonl. Never send the
    /// folder, tab title or host error, and don't log the same wait on every sweep.
    fn folder_deferred(&self, id: &str, reason: &'static str) {
        if self.mem().folder_deferrals.insert(id.to_owned(), reason) == Some(reason) {
            return;
        }
        self.host.port().connection().send(
            "sessions.mutationLog",
            &serde_json::json!({
                "source": "user-data-migration",
                "message": "bot_folder_move_deferred",
                "details": {"botHash": &crate::sha256_hex(id.as_bytes())[..12], "reason": reason}
            }),
        );
    }

    /// Treat both ends of an interrupted move as untrusted registry data. In particular
    /// an interrupted rename is not permission to restore a directory into a project.
    fn permits_move(&self, bot: &BotRecord, from: &str, to: &str) -> bool {
        let Some(root) = &self.bots_root else {
            return false;
        };
        let plain = |path: &str| {
            let path = Path::new(path);
            if !path.is_absolute()
                || path.file_name().is_none()
                || path
                    .components()
                    .any(|part| part == std::path::Component::ParentDir)
                || crate::paths::bot_folder_through_link(root, path)
            {
                return false;
            }
            crate::paths::managed_bot_roots(root).iter().any(|base| {
                path.parent().is_some_and(|p| crate::paths::holds(base, p))
                    && crate::paths::real_bots_root(base).is_ok()
            })
        };
        let bots = self.bots();
        bot.managed_folder != Some(false)
            && (bot.folder == from || bot.folder == to)
            && from != to
            && plain(from)
            && plain(to)
            && (Path::new(from).parent() == Path::new(to).parent()
                || crate::paths::legacy_bot_relocation(root, Path::new(from)).is_some_and(|old| {
                    Path::new(to) == old || Path::new(to) == root.join(slug(&bot.name))
                }))
            && !bot_folders::claimed(&bots, from, Some(&bot.id))
            && !bot_folders::claimed(&bots, to, Some(&bot.id))
    }

    /// A running chat, or an open descendant whose session may not be rebased onto the bot's root.
    fn turn_in(&self, folder: &str) -> Option<(String, &'static str)> {
        let state = self.host.state();
        state
            .tabs
            .iter()
            .find(|tab| {
                tab.device.is_none()
                    && within(&tab.cwd, folder)
                    && (tab.busy
                        || tab.resuming
                        || !crate::agentctl::runtime::same_bot_cwd(&tab.cwd, folder))
            })
            .map(|tab| {
                let reason = if tab.busy {
                    "source_active"
                } else if tab.resuming {
                    "source_resuming"
                } else {
                    "descendant_tab"
                };
                (tab.name().to_owned(), reason)
            })
    }

    /// A name that was occupied at launch may now be available. Recheck it on edits,
    /// without rescanning the host's session index on every background bot pass.
    pub(super) async fn sweep_for_edit(&self, bot: &BotRecord, name: &str) {
        if bot.managed_folder != Some(false)
            && self.bots_root.as_ref().is_some_and(|root| {
                let target = root.join(slug(name));
                target.is_dir() && !same_directory(&target, Path::new(&bot.folder))
            })
        {
            self.sweep_bot_folders().await;
        }
    }

    /// Renames `bot`, retitles its routines, notifies an existing home, and follows its name on disk.
    pub async fn rename_bot(&self, bot: &BotRecord, name: &str) -> R<(BotRecord, String)> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > super::bots::NAME_MAX {
            return fail(format!(
                "A bot's name is 1 to {} characters.",
                super::bots::NAME_MAX
            ));
        }
        self.sweep_for_edit(bot, name).await;
        let _guard = self.bot_moves.write().await;
        let bot = &self.bot_by_id(&bot.id)?;
        if bot.moving.is_some() {
            return fail("The bot's folder is moving. Try again after the move.");
        }
        self.mem()
            .folder_unmoved
            .remove(&format!("{}\n{}", bot.id, bot.folder));
        if name == bot.name {
            self.bots()
                .change_checked(&bot.id, |record| {
                    record.renamed_from.get_or_insert_with(|| bot.name.clone());
                })
                .map_err(Fail::Tool)?;
            let folder = self.follow_locked(&bot.id).await?;
            return Ok((self.bot_by_id(&bot.id)?, folder));
        }
        if self
            .bots()
            .find(name)
            .is_some_and(|other| other.id != bot.id)
        {
            return fail(format!("There is already a bot named \"{name}\"."));
        }
        // Preserve provenance through successive renames while a running turn keeps the
        // original directory in use. A new display name alone never proves ownership.
        let owned = self
            .bots_root
            .as_deref()
            .and_then(|root| Folder::owned(root, bot, &self.bots()));
        let custom = owned.is_none()
            && self
                .bots_root
                .as_deref()
                .is_some_and(|root| Folder::unrecognized(root, bot));
        self.bots()
            .change_checked(&bot.id, |record| {
                if let Some(folder) = owned {
                    record.folder_identity = Some(folder.identity);
                } else if custom {
                    record.managed_folder = Some(false);
                }
                record.name = name.to_owned();
                record.renamed_from = Some(bot.name.clone());
            })
            .map_err(Fail::Tool)?;
        self.bots_changed();
        if let Some(source) = self.schedule_source(None) {
            let ours = |schedule: &Schedule| {
                within(&schedule.draft.cwd, &bot.folder)
                    || schedule
                        .draft
                        .wake_session
                        .as_deref()
                        .is_some_and(|session| bot.has_session(session))
            };
            match source.schedules().await {
                Ok(schedules) => {
                    for schedule in schedules.iter().filter(|&schedule| ours(schedule)) {
                        let Some(title) = renamed_title(&schedule.draft.name, &bot.name, name)
                        else {
                            continue;
                        };
                        if schedule.needs_host_activation
                            && crate::schedules::move_dormant_routine(
                                &self
                                    .bots()
                                    .schedules_file()
                                    .map_err(super::super::fail::Fail::Tool)?,
                                bot,
                                &schedule.id,
                                Some(&title),
                                None,
                            )
                            .map_err(super::super::fail::Fail::Tool)?
                        {
                            continue;
                        }
                        if let Err(error) = source
                            .update(&schedule.id, |mut draft| {
                                draft.name = title;
                                draft
                            })
                            .await
                        {
                            eprintln!(
                                "[bots] {name}: routine {} kept its title: {}",
                                schedule.id,
                                error.message()
                            );
                        }
                    }
                }
                Err(error) => eprintln!(
                    "[bots] {name}: its routines kept their titles: {}",
                    error.message()
                ),
            }
        }
        if let Some(home) = bot.home.as_deref() {
            self.note_session(
                home,
                &format!("You were renamed from {} to {name}.", bot.name),
            )
            .await;
        }
        let folder = self.follow_locked(&bot.id).await?;
        Ok((self.bot_by_id(&bot.id)?, folder))
    }

    pub async fn follow_name(&self, id: &str) -> R<String> {
        let _move = self.bot_moves.write().await;
        self.follow_locked(id).await
    }

    async fn follow_locked(&self, id: &str) -> R<String> {
        let mut bot = self.bot_by_id(id)?;
        if let Some(intent) = &bot.moving {
            // A damaged intent must not fence another project's tabs or watches.
            if !self.permits_move(&bot, &intent.from, &intent.to) {
                return fail("The saved move no longer belongs to this bot.");
            }
            let _tabs = self
                .host
                .claim_bot_folders(&intent.from, Some(&intent.to))
                .await?;
            let routines = self
                .pause_bot_routines(&bot, &intent.from, Some(&intent.to))
                .await?;
            return self.finish_or_restore(id, routines.as_ref()).await;
        }
        let old = bot.renamed_from.as_ref();
        let Some(root) = self.bots_root.as_deref() else {
            self.folder_deferred(id, "root_unavailable");
            return Ok(format!("Its folder is {}.", bot.folder));
        };
        let path = Path::new(&bot.folder);
        let managed = Folder::owned(root, &bot, &self.bots());
        // Keep explicit renames of old, nested installations. Never infer ownership of a
        // custom path, a link, a replacement directory or a folder shared with another bot.
        let legacy = old.is_some()
            && bot.managed_folder.is_none()
            && path
                .parent()
                .is_some_and(|parent| parent != root && !same_directory(parent, root))
            && crate::paths::managed_bot_roots(root).iter().any(|base| {
                crate::paths::real_bots_root(base).is_ok() && unmovable(base, &bot.folder).is_none()
            })
            && !bot_folders::claimed(&self.bots(), &bot.folder, Some(id));
        if let Some(folder) = managed {
            // Bind an upgraded registry's first move before awaiting any host service.
            bot.folder_identity = Some(folder.identity);
        } else if !legacy {
            if bot.managed_folder != Some(false) {
                self.folder_deferred(id, "ownership_unverified");
            }
            if old.is_some() {
                self.change_bot(id, |record| record.renamed_from = None)?;
            }
            return Ok(format!("Its folder stays {}.", bot.folder));
        }
        let Some(parent) = path.parent() else {
            return fail("Invalid bot folder.");
        };
        let target = bot_folders::available(parent, &self.bots(), &bot.name, Some(&bot))?
            .to_string_lossy()
            .into_owned();
        if let Some(old) = old.filter(|old| **old != bot.name) {
            super::bot_files::rename_soul_title(path, old, &bot.name)?;
        }
        if target == bot.folder {
            if path
                .file_name()
                .is_some_and(|leaf| leaf != slug(&bot.name).as_str())
            {
                self.folder_deferred(id, "target_occupied");
            } else {
                self.mem().folder_deferrals.remove(id);
            }
            if old.is_some() {
                self.change_bot(id, |record| record.renamed_from = None)?;
            }
            return Ok(format!("Its folder is {}.", bot.folder));
        }
        if let Some((chat, reason)) = self.turn_in(&bot.folder) {
            self.folder_deferred(id, reason);
            return Ok(format!(
                "Its folder moves to {target} once \"{chat}\" no longer uses it."
            ));
        }
        let key = format!("{}\n{}", bot.id, bot.folder);
        if self.mem().folder_unmoved.contains(&key) {
            return Ok(format!(
                "Its folder stays {} until Momo starts again.",
                bot.folder
            ));
        }
        self.move_folder(&bot, &target, key).await
    }

    /// Moves an idle bot an older Momo made directly in `~/.omp/bots` to `~/.momo/bots/<slug>` through the
    /// rename's durable intent (`begin_move`, `finish_move`); a sentence on where its folder is, None when it is no such
    /// bot or waits for a turn to end. A move that may never happen (or failed this launch) is logged once and the
    /// folder stays, whole, where it was.
    pub async fn relocate_legacy(&self, id: &str) -> R<Option<String>> {
        let _move = self.bot_moves.write().await;
        let bot = self.bot_by_id(id)?;
        let Some(root) = self.bots_root.as_deref() else {
            return Ok(None);
        };
        if bot.managed_folder == Some(false) || bot.moving.is_some() || bot.renamed_from.is_some() {
            return Ok(None);
        }
        let Some(target) = crate::paths::legacy_bot_relocation(root, Path::new(&bot.folder)) else {
            return Ok(None);
        };
        let key = format!("{}\n{}", bot.id, bot.folder);
        if self.mem().folder_unmoved.contains(&key) {
            return Ok(None);
        }
        let original = target;
        let target = root.join(slug(&bot.name)).to_string_lossy().into_owned();
        let legacy = crate::paths::managed_bot_roots(root)
            .into_iter()
            .nth(1)
            .unwrap_or_default();
        let shared = {
            let bots = self.bots();
            !bots.can_reconcile()
                || bot_folders::claimed(&bots, &bot.folder, Some(id))
                || bot_folders::claimed(&bots, &target, Some(id))
        };
        let refused = crate::paths::real_bots_root(&legacy)
            .err()
            .or_else(|| unmovable(&legacy, &bot.folder))
            .or_else(|| {
                shared.then(|| "another bot's folder is it, holds it or sits in it".to_owned())
            })
            .or_else(|| crate::paths::make_real_bots_root(root).err())
            .or_else(|| {
                (std::fs::symlink_metadata(&original).is_ok()
                    || std::fs::symlink_metadata(&target).is_ok()
                    || self.bots().of_folder(&target).is_some())
                .then(|| format!("{target} is taken"))
            });
        if let Some(why) = refused {
            self.folder_deferred(id, "legacy_destination_unsafe");
            self.mem().folder_unmoved.insert(key);
            eprintln!(
                "[bots] {}: its folder stays {}: {why}",
                bot.name, bot.folder
            );
            return Ok(Some(format!("Its folder stays {}: {why}.", bot.folder)));
        }
        if let Some((_, reason)) = self.turn_in(&bot.folder) {
            self.folder_deferred(id, reason);
            return Ok(None);
        }
        self.move_folder(&bot, &target, key).await.map(Some)
    }

    fn move_sessions(&self, bot: &BotRecord, from: &str) -> Vec<String> {
        let state = self.host.state();
        let mut sessions = Vec::new();
        for path in bot
            .home
            .iter()
            .chain(&bot.sessions)
            .chain(&bot.room_chats)
            .chain(&bot.model_due)
            .chain(bot.superseded_sessions.values())
            .chain(bot.chat_pins.iter().map(|pin| &pin.path))
            // Moved stock files also remain addressable as aliases. Only move
            // predecessors that still have a journal (backend switches can keep one).
            .chain(bot.superseded_sessions.keys().filter(|old| {
                !Path::new(old).is_absolute() || Path::new(old).try_exists().unwrap_or(true)
            }))
            .chain(
                state
                    .tabs
                    .iter()
                    .filter(|t| {
                        t.device.is_none() && crate::agentctl::runtime::same_bot_cwd(&t.cwd, from)
                    })
                    .filter_map(|t| t.session_path.as_ref()),
            )
        {
            if !sessions.contains(path) {
                sessions.push(path.clone());
            }
        }
        sessions
    }

    pub(super) async fn pause_bot_routines(
        &self,
        bot: &BotRecord,
        from: &str,
        to: Option<&str>,
    ) -> R<Option<BotChange>> {
        let Ok(file) = self.bots().schedules_file() else {
            return Ok(None);
        };
        let Some(source) = self.schedule_source(None) else {
            if file.try_exists().unwrap_or(true) {
                return fail("This computer's schedules are still opening.");
            }
            return Ok(None);
        };
        let affected = |path: &str| within(path, from) || to.is_some_and(|next| within(path, next));
        let mut ids = std::collections::HashSet::new();
        for mut schedule in source.schedules().await? {
            let draft = &mut schedule.draft;
            if affected(&draft.cwd)
                || draft
                    .wake_session
                    .as_deref()
                    .is_some_and(|session| bot.has_session(session) || bot.is_room_chat(session))
                || matches!(&draft.results_to, Some(ScheduleResultsTo::Session { session }) if bot.has_session(session) || bot.is_room_chat(session))
                || watch_path(draft).is_some_and(|path| affected(path))
            {
                ids.insert(schedule.id);
            }
        }
        crate::schedules::triggers::pause_bot_sources(&file, ids, to.is_none())
            .await
            .map_err(Fail::Tool)
    }

    async fn move_folder(&self, bot: &BotRecord, target: &str, key: String) -> R<String> {
        // Keep worktree restores and session handoffs out of both directories during
        // preflight and the disk rename. Release before stock moves its own journals,
        // which also claim their destination through disk::arriving.
        let Some(source_claim) = crate::disk::Removing::begin(Path::new(&bot.folder)) else {
            self.folder_deferred(&bot.id, "source_restore");
            return Ok("Its folder stays in place while it is being restored.".into());
        };
        let Some(target_claim) = crate::disk::Removing::begin(Path::new(target)) else {
            self.folder_deferred(&bot.id, "target_restore");
            return Ok("Its folder stays in place while the destination is being restored.".into());
        };
        let Ok(_tabs) = self.host.claim_bot_folders(&bot.folder, Some(target)).await else {
            self.folder_deferred(&bot.id, "tab_claim");
            return Ok("Its folder stays in place while another tab uses either folder.".into());
        };
        let mut sessions = self.move_sessions(bot, &bot.folder);
        // An old chat can still point at a missing directory. Do not attach that
        // conversation (or restart its tab) as part of a different bot's move.
        let distinct = !within(target, &bot.folder);
        if distinct
            && self
                .host
                .ask::<()>("bots.folderIdle", serde_json::json!({ "folder": target }))
                .await
                .is_err()
        {
            self.folder_deferred(&bot.id, "target_tab");
            return Ok("Its folder stays in place because a tab uses the proposed folder.".into());
        }
        for row in self.host.stored(None, None).await? {
            if row.device.is_some() || row.path.is_empty() {
                continue;
            }
            if !within(&row.cwd, &bot.folder) {
                if distinct && within(&row.cwd, target) && !sessions.contains(&row.path) {
                    self.folder_deferred(&bot.id, "target_history");
                    return Ok(
                        "Its folder stays in place because another chat uses the proposed folder."
                            .into(),
                    );
                }
                continue;
            }
            if !crate::agentctl::runtime::same_bot_cwd(&row.cwd, &bot.folder)
                || row
                    .bot_chat_id
                    .as_ref()
                    .is_some_and(|owner| *owner != bot.id)
            {
                self.folder_deferred(&bot.id, "source_history");
                return Ok("Its folder stays in place because another chat uses it.".into());
            }
            if !sessions.contains(&row.path) {
                sessions.push(row.path);
            }
        }
        if self.bots().all().iter().any(|other| {
            other.id != bot.id
                && sessions.iter().any(|session| {
                    other.has_session(session)
                        || other.is_room_chat(session)
                        || other.chat_pins.iter().any(|pin| pin.path == *session)
                })
        }) {
            self.folder_deferred(&bot.id, "shared_chat");
            return Ok("Its folder stays in place because another bot uses a chat.".into());
        }
        let routines = match self
            .pause_bot_routines(bot, &bot.folder, Some(target))
            .await
        {
            Ok(routines) => routines,
            Err(error) => {
                self.folder_deferred(&bot.id, "schedules");
                return Ok(format!(
                    "Its folder stays {} for now: {}",
                    bot.folder,
                    error.message()
                ));
            }
        };
        let mut released = false;
        let plan = self
            .host
            .relocate_bot(&bot.folder, target, &sessions, true)
            .await;
        let result = match plan {
            Ok(plan) if sessions.iter().all(|s| plan.contains_key(s)) => {
                if let Err(error) = self.host.release_folder(&bot.folder).await {
                    if error.has_code(crate::agentctl::bot_folder::PROCESS_HELD) {
                        self.folder_deferred(&bot.id, "process_held");
                        self.mem().folder_unmoved.insert(key);
                    } else {
                        self.folder_deferred(&bot.id, "release_failed");
                    }
                    return Ok(format!(
                        "Its folder stays {} for now: {}",
                        bot.folder,
                        error.message()
                    ));
                }
                released = true;
                self.begin_move(bot, target, plan)
            }
            Ok(_) => fail("The host could not locate every session."),
            Err(error) => Err(error),
        };
        drop((source_claim, target_claim));
        if let Err(error) = result {
            self.folder_deferred(
                &bot.id,
                if released {
                    "move_start"
                } else {
                    "session_preflight"
                },
            );
            self.mem().folder_unmoved.insert(key);
            if released && self.bot_by_id(&bot.id)?.moving.is_none() {
                self.host
                    .restart_folder_tabs(
                        &bot.folder,
                        &bot.folder,
                        &bot.folder,
                        &HashMap::new(),
                        &HashMap::new(),
                        false,
                    )
                    .await?;
            }
            eprintln!(
                "[bots] {} stays where it is: {}",
                bot.folder,
                error.message()
            );
            return Ok(format!(
                "Its folder stays {}: {}",
                bot.folder,
                error.message()
            ));
        }
        self.finish_or_restore(&bot.id, routines.as_ref()).await
    }

    async fn finish_or_restore(&self, id: &str, routines: Option<&BotChange>) -> R<String> {
        let bot = self.bot_by_id(id)?;
        let Some(intent) = bot.moving.clone() else {
            return Ok(format!("Its folder is {}.", bot.folder));
        };
        let FolderMove {
            from,
            to,
            sessions,
            pending_rename,
            bindings,
        } = intent;
        if !self.permits_move(&bot, &from, &to) {
            return fail("The saved move no longer belongs to this bot.");
        }
        let identity = bot
            .folder_identity
            .clone()
            .or_else(|| directory_identity(Path::new(&bot.folder)).ok())
            .ok_or_else(|| Fail::Tool("Cannot verify the moving bot's folder.".into()))?;
        if directory_identity(Path::new(&bot.folder)).as_ref().ok() != Some(&identity) {
            return fail("The moving bot folder has changed.");
        }
        if pending_rename {
            // Never rebase unrelated preferences, watches or journals toward the original
            // folder if we stopped before any metadata updates, even if someone has since
            // created a different directory under the proposed name.
            self.bots()
                .change_checked(id, |record| {
                    if record.folder == from {
                        record.moving = None;
                    } else if let Some(intent) = &mut record.moving {
                        intent.pending_rename = false;
                    }
                })
                .map_err(Fail::Tool)?;
            if bot.folder == from {
                self.folder_deferred(id, "interrupted");
                self.bots_changed();
                return Ok(format!("Its folder stays {from}."));
            }
        }
        let reason = if bot.folder == from {
            "An interrupted move was cancelled.".to_owned()
        } else {
            let Err(error) = self.finish_move(id, routines).await else {
                return Ok(format!("Its folder moved from {from} to {to}."));
            };
            if self.host.release_folder(&to).await.is_err()
                || move_directory(&to, &from, &identity).is_err()
            {
                // Keep the launch gate and retry the verified destination next pass.
                return fail(format!(
                    "The bot remains at {to} pending recovery: {}",
                    error.message()
                ));
            }
            self.bots()
                .change(id, |record| record.folder.clone_from(&from));
            error.message()
        };
        self.mem().folder_unmoved.insert(format!("{id}\n{from}"));
        self.folder_deferred(id, "rollback");
        let mut actual = HashMap::new();
        let mut reverse = HashMap::new();
        let plan = sessions.unwrap_or_default();
        let moved_home = bot.home.as_ref().and_then(|home| plan.get(home)).cloned();
        for (old, new) in plan {
            let native = crate::schedules::rules::native_session_id(&old);
            // Stock can keep the same file for a case-only change and still
            // rewrite its cwd. Restore that header even though the file exists.
            let file = if native
                || ((old == new || !Path::new(&old).exists()) && Path::new(&new).is_file())
            {
                // A failed journal rollback leaves the intent in place for another pass.
                self.host.restore_bot_session(&new, &to, &from).await?
            } else {
                old.clone()
            };
            reverse.insert(new, file.clone());
            actual.insert(old, file);
        }
        let mut back = bot;
        back.home = moved_home;
        back.moving = Some(FolderMove {
            from: to.clone(),
            to: from.clone(),
            sessions: None,
            pending_rename: false,
            bindings: None,
        });
        self.move_schedules(&back, &to, &from, &reverse).await?;
        self.move_metadata(id, &to, &from, &reverse, bindings.as_deref(), true)?;
        if let Some(routines) = routines {
            routines.checkpoint().map_err(Fail::Tool)?;
        }
        back.folder.clone_from(&from);
        self.refresh_bot_launch(&back)?;
        self.bots()
            .change_checked(id, |record| {
                record.folder.clone_from(&from);
                Self::map_bot_sessions(record, &actual);
                record.moving = None;
            })
            .map_err(Fail::Tool)?;
        self.bots_changed();
        self.host
            .restart_folder_tabs(
                &from,
                &to,
                &from,
                &actual,
                &reverse,
                bindings.is_some_and(|b| !b.user_mcp.is_empty()),
            )
            .await?;
        Ok(format!("Its folder stays {from}: {reason}"))
    }

    /// Saves the intent, renames the directory and points the registry at `to`. A rename that fails (on Windows, a
    /// folder something holds open) clears the intent and leaves the folder where it was.
    pub fn begin_move(
        &self,
        bot: &BotRecord,
        to: &str,
        sessions: HashMap<String, String>,
    ) -> R<()> {
        let from = bot.folder.clone();
        if !self.permits_move(bot, &from, to) {
            return fail("The bot folder is no longer safe to move.");
        }
        let intent = FolderMove {
            pending_rename: true,
            bindings: self.folder_bindings(&from, to)?,
            sessions: Some(sessions),
            from: from.clone(),
            to: to.to_owned(),
        };
        let identity =
            directory_identity(Path::new(&from)).map_err(|e| Fail::Tool(e.to_string()))?;
        let mut bots = self.bots();
        if bots
            .find(&bot.id)
            .is_none_or(|now| now.id != bot.id || now.folder != from || now.name != bot.name)
            || bot
                .folder_identity
                .as_ref()
                .is_some_and(|saved| saved != &identity)
            || bot_folders::claimed(&bots, &from, Some(&bot.id))
            || bot_folders::claimed(&bots, to, Some(&bot.id))
        {
            return fail("The bot's folder changed before the move.");
        }
        bots.change_checked(&bot.id, |record| {
            record.folder_identity = Some(identity.clone());
            record.moving = Some(intent);
        })
        .map_err(Fail::Tool)?;
        if let Err(error) = move_directory(&from, to, &identity) {
            if directory_identity(Path::new(&from)).is_ok_and(|actual| actual == identity) {
                bots.change(&bot.id, |record| record.moving = None);
            }
            return fail(format!(
                "Could not move {from} to {to}: {error}. Close what has the folder open."
            ));
        }
        if let Err(error) = bots.change_checked(&bot.id, |record| {
            record.folder = to.to_owned();
            if let Some(intent) = &mut record.moving {
                intent.pending_rename = false;
            }
        }) {
            if move_directory(to, &from, &identity).is_ok() {
                bots.change(&bot.id, |record| record.moving = None);
            } else {
                // The durable intent still covers both names. Keep the live registry on the
                // verified target while the original name is unavailable.
                bots.change(&bot.id, |record| record.folder = to.to_owned());
            }
            return fail(error);
        }
        Ok(())
    }

    /// Finishes `id`'s move once its folder is at the target: main moves its chats' sessions (an open chat starts again
    /// on its moved file), its routines follow the folder and the sessions, and the intent and the rename record go.
    /// Runs again safely.
    async fn finish_move(&self, id: &str, routines: Option<&BotChange>) -> R<()> {
        let bot = self.bot_by_id(id)?;
        let Some(FolderMove {
            from, to, bindings, ..
        }) = bot.moving.clone()
        else {
            return Ok(());
        };
        let mut sessions = self.move_sessions(&bot, &from);
        if let Some(plan) = bot.moving.as_ref().and_then(|mv| mv.sessions.as_ref()) {
            if sessions.iter().any(|path| !plan.contains_key(path)) {
                return fail("A bot chat changed after its folder move was checked.");
            }
            for path in plan.keys() {
                if !sessions.contains(path) {
                    sessions.push(path.clone());
                }
            }
        }
        let moved = self.host.relocate_bot(&from, &to, &sessions, false).await?;
        if let Some(missing) = sessions
            .iter()
            .find(|s| moved.get(*s).is_none_or(String::is_empty))
        {
            return fail(format!(
                "The moved session {missing} has not been located in {to}."
            ));
        }
        self.move_schedules(&bot, &from, &to, &moved).await?;
        self.move_metadata(id, &from, &to, &moved, bindings.as_deref(), false)?;
        if let Some(routines) = routines {
            routines.checkpoint().map_err(Fail::Tool)?;
        }
        let mut launch = bot;
        launch.folder.clone_from(&to);
        Self::map_folder_references(&mut launch, &from, &to);
        self.refresh_bot_launch(&launch)?;
        self.bots()
            .change_checked(id, |record| {
                record.folder = to.clone();
                Self::map_folder_references(record, &from, &to);
                Self::map_bot_sessions(record, &moved);
                record.moving = None;
                record.renamed_from = None;
            })
            .map_err(Fail::Tool)?;
        self.bots_changed();
        // This is the commit point. A viewer that disconnected while the bot was moving
        // must not roll back the folder or a backend which has already resumed in it.
        self.mem().folder_deferrals.remove(id);
        if let Err(error) = self
            .host
            .restart_folder_tabs(
                &from,
                &to,
                &to,
                &moved,
                &HashMap::new(),
                bindings.is_some_and(|b| !b.user_mcp.is_empty()),
            )
            .await
        {
            eprintln!(
                "[bots] could not resume a chat in {to}: {}",
                error.message()
            );
        }
        Ok(())
    }

    fn move_metadata(
        &self,
        id: &str,
        from: &str,
        to: &str,
        moved: &HashMap<String, String>,
        bindings: Option<&FolderBindings>,
        restore: bool,
    ) -> R<()> {
        self.move_memory_review(id, from, to, moved)?;
        self.move_layouts(from, to, moved, bindings, restore)?;
        self.rooms().move_threads(id, moved).map_err(Fail::Tool)?;
        self.across().move_asked(id, moved).map_err(Fail::Tool)?;
        for (old, new) in moved {
            if old == new {
                continue;
            }
            self.promote_local_session(old, new);
            // The shared promotion path logs failed stores. Do not commit a directory
            // change while any local durable address still points at the old journal.
            let held = self
                .items()
                .still_addresses(old)
                .map_err(|e| Fail::Tool(e.to_string()))?;
            if held
                || self.bots().all().iter().any(|owner| {
                    owner
                        .workers
                        .iter()
                        .any(|worker| worker.device.is_none() && worker.session == *old)
                })
            {
                return fail("A worker or work item still uses the previous bot chat.");
            }
        }
        Ok(())
    }

    async fn move_schedules(
        &self,
        bot: &BotRecord,
        from: &str,
        to: &str,
        moved: &HashMap<String, String>,
    ) -> R<()> {
        let map = |path: &str| moved.get(path).cloned().unwrap_or_else(|| path.to_owned());
        if let Some(source) = self.schedule_source(None) {
            for schedule in source.schedules().await? {
                let draft = &schedule.draft;
                let wakes = draft
                    .wake_session
                    .as_deref()
                    .is_some_and(|session| moved.contains_key(session));
                let reports = matches!(&draft.results_to, Some(ScheduleResultsTo::Session { session }) if moved.contains_key(session));
                let watches = watch_path(&mut draft.clone()).is_some_and(|path| within(path, from));
                if !(wakes || reports || watches || within(&draft.cwd, from)) {
                    continue;
                }
                if schedule.needs_host_activation {
                    let home = bot
                        .home
                        .as_ref()
                        .and_then(|home| moved.get(home))
                        .ok_or_else(|| {
                            super::super::fail::Fail::Tool(
                                "The routine's moved home is missing.".into(),
                            )
                        })?;
                    if crate::schedules::move_dormant_routine(
                        &self
                            .bots()
                            .schedules_file()
                            .map_err(super::super::fail::Fail::Tool)?,
                        bot,
                        &schedule.id,
                        None,
                        Some(home),
                    )
                    .map_err(super::super::fail::Fail::Tool)?
                    {
                        continue;
                    }
                }
                source
                    .update(&schedule.id, |mut draft| {
                        draft.cwd = rebased(&draft.cwd, from, to);
                        if let Some(path) = watch_path(&mut draft) {
                            *path = rebased(path, from, to);
                        }
                        draft.wake_session = draft.wake_session.as_deref().map(map);
                        if let Some(ScheduleResultsTo::Session { session }) = &mut draft.results_to
                        {
                            *session = map(session.as_str());
                        }
                        draft
                    })
                    .await?;
            }
        }
        Ok(())
    }

    fn map_folder_references(record: &mut BotRecord, from: &str, to: &str) {
        if let Some(handle) = &mut record.home_handle {
            handle.cwd = Some(to.into());
        }
        for project in &mut record.skill_projects {
            *project = rebased(project, from, to);
        }
        for worker in record.workers.iter_mut().filter(|w| w.device.is_none()) {
            worker.cwd = rebased(&worker.cwd, from, to);
        }
    }

    fn map_bot_sessions(record: &mut BotRecord, moved: &HashMap<String, String>) {
        let map = |path: &str| moved.get(path).cloned().unwrap_or_else(|| path.to_owned());
        record.home = record.home.as_deref().map(map);
        if let Some(peer) = record.peer_create.as_mut() {
            peer.session_id = peer.session_id.as_deref().map(map);
        }
        record.superseded_sessions = std::mem::take(&mut record.superseded_sessions)
            .into_iter()
            .map(|(old, current)| (map(&old), map(&current)))
            .filter(|(old, current)| old != current)
            .collect();
        // Viewers cache closed tabs independently. Publish the checked stock path
        // mapping through the same authoritative alias table as a backend handoff.
        for (old, new) in moved {
            if old != new
                && (record.has_session(old)
                    || record.is_room_chat(old)
                    || record.home.as_ref() == Some(new))
            {
                record.superseded_sessions.insert(old.clone(), new.clone());
            }
        }
        let room_chats = record.room_chats.iter_mut().chain(&mut record.model_due);
        for session in record.sessions.iter_mut().chain(room_chats) {
            *session = map(session.as_str());
        }
        for pin in &mut record.chat_pins {
            if let Some(new) = moved.get(&pin.path) {
                pin.path.clone_from(new);
            }
        }
        for worker in &mut record.workers {
            worker.opened_by_session = worker.opened_by_session.as_deref().map(map);
            if worker.device.is_none() {
                worker.session = map(&worker.session);
            }
        }
    }

    /// The bot pass's part: a move whose folder is already at its target is finished, and a renamed bot's folder that
    /// waited for a turn to end follows its name.
    pub async fn finish_moves(&self) {
        let owed: Vec<BotRecord> = self
            .bots()
            .all()
            .iter()
            .filter(|bot| {
                bot.renamed_from.is_some()
                    || bot.moving.is_some()
                    || (bot.managed_folder != Some(false)
                        && self.bots_root.as_ref().is_some_and(|root| {
                            let path = Path::new(&bot.folder);
                            path.parent().is_some_and(|parent| {
                                crate::paths::holds(root, parent)
                                    && crate::paths::holds(parent, root)
                            }) && path
                                .file_name()
                                .is_some_and(|leaf| leaf != slug(&bot.name).as_str())
                        }))
            })
            .cloned()
            .collect();
        for bot in &owed {
            if let Err(error) = self.follow_name(&bot.id).await {
                self.folder_deferred(
                    &bot.id,
                    if bot.moving.is_some() {
                        "recovery_failed"
                    } else {
                        "reconcile_failed"
                    },
                );
                eprintln!(
                    "[bots] {}: its folder {} has not followed its name yet: {}",
                    bot.name,
                    bot.folder,
                    error.message()
                );
            }
        }
        let Some(root) = self.bots_root.clone() else {
            return;
        };
        let legacy: Vec<String> = self
            .bots()
            .all()
            .iter()
            .filter(|bot| {
                crate::paths::legacy_bot_relocation(&root, Path::new(&bot.folder)).is_some()
            })
            .map(|bot| bot.id.clone())
            .collect();
        self.mem()
            .folder_deferrals
            .retain(|id, _| owed.iter().any(|bot| &bot.id == id) || legacy.contains(id));
        for id in legacy {
            if let Err(error) = self.relocate_legacy(&id).await {
                self.folder_deferred(&id, "legacy_relocation_failed");
                eprintln!(
                    "[bots] {id}: its folder stays in the legacy bots folder for now: {}",
                    error.message()
                );
            }
        }
    }

    /// At start, before any chat runs: a move a crash cut off points the registry at whichever side holds the folder;
    /// the bot pass finishes it.
    pub fn settle_moves(&self) {
        let bots: Vec<BotRecord> = self.bots().all().to_vec();
        for bot in bots {
            let Some(FolderMove { from, to, .. }) = bot.moving.clone() else {
                continue;
            };
            if !self.permits_move(&bot, &from, &to) {
                eprintln!("[bots] ignored unsafe move for {}", bot.id);
                continue;
            }
            if let Some(identity) = &bot.folder_identity {
                if let Some(temp) = intermediate(&from, &to, identity)
                    && directory_identity(&temp).as_ref().ok() == Some(identity)
                    && let Err(error) = move_directory(&temp.to_string_lossy(), &from, identity)
                {
                    eprintln!(
                        "[bots] kept interrupted folder move at {}: {error}",
                        temp.display()
                    );
                    continue;
                }
                let matches = |path: &str| {
                    directory_identity(Path::new(path)).as_ref().ok() == Some(identity)
                };
                if matches(&to) && matches(&from) {
                    let target = Path::new(&to);
                    let has_target_name = target
                        .parent()
                        .and_then(|parent| std::fs::read_dir(parent).ok())
                        .is_some_and(|mut entries| {
                            entries.any(|entry| {
                                entry.is_ok_and(|entry| {
                                    nfc(&entry.file_name().to_string_lossy())
                                        == nfc(&target
                                            .file_name()
                                            .unwrap_or_default()
                                            .to_string_lossy())
                                })
                            })
                        });
                    self.bots().change(&bot.id, |record| {
                        record.folder = if has_target_name { to } else { from }
                    });
                    continue;
                }
                if matches(&to) || matches(&from) {
                    self.bots().change(&bot.id, |record| {
                        record.folder = if matches(&to) { to } else { from }
                    });
                    continue;
                }
                eprintln!(
                    "[bots] neither folder of the interrupted move matches {}",
                    bot.id
                );
                continue;
            }
            match (Path::new(&from).exists(), Path::new(&to).exists()) {
                (false, true) => {
                    self.bots().change(&bot.id, |record| record.folder = to);
                }
                (true, false) => {
                    eprintln!(
                        "[bots] {}: its folder never moved to {to}; it stays in {from}",
                        bot.name
                    );
                    self.bots().change(&bot.id, |record| {
                        record.folder = from;
                        // A crash after reversing the rename may still owe stock journals their old cwd.
                        if record
                            .moving
                            .as_ref()
                            .is_none_or(|mv| mv.sessions.is_none())
                        {
                            record.moving = None;
                        }
                    });
                }
                (both, _) => {
                    eprintln!(
                        "[bots] {}: {} of {from} and {to} exist; its folder stays {}",
                        bot.name,
                        if both { "both" } else { "neither" },
                        bot.folder
                    );
                    self.bots().change(&bot.id, |record| record.moving = None);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_routine_title_follows_only_its_bots_own_name() {
        assert_eq!(
            renamed_title("Ada: Weekly report", "Ada", "Bea").as_deref(),
            Some("Bea: Weekly report")
        );
        assert_eq!(
            renamed_title("[agent] Ada: digest", "Ada", "Bea").as_deref(),
            Some("[agent] Bea: digest")
        );
        assert_eq!(renamed_title("Adam: digest", "Ada", "Bea"), None);
        assert_eq!(renamed_title("Nightly", "Ada", "Bea"), None);
    }

    #[test]
    fn a_path_rebases_only_inside_its_folder() {
        assert_eq!(
            Path::new(&rebased("/b/ada/x", "/b/ada", "/b/bea")),
            Path::new("/b/bea/x")
        );
        #[cfg(target_os = "macos")]
        assert_eq!(
            rebased("/private/var/b/모모/SKILL.md", "/var/b/모모", "/var/b/New"),
            "/var/b/New/SKILL.md"
        );
        #[cfg(windows)]
        assert_eq!(
            Path::new(&rebased(
                r"\\?\C:\Users\Person\.momo\bots\MOMO\file",
                r"c:\users\person\.momo\bots\momo",
                r"C:\Users\Person\.momo\bots\New"
            )),
            Path::new(r"C:\Users\Person\.momo\bots\New\file")
        );
        assert_eq!(rebased("/b/ada", "/b/ada", "/b/bea"), "/b/bea");
        assert_eq!(rebased("/b/adam", "/b/ada", "/b/bea"), "/b/adam");
    }
}
