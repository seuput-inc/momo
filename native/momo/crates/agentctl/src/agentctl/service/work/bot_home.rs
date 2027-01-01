//! Resolve Home on its owning host before any client opens a tab. The registry commits the
//! stock file or native resume handle even for a conversation with no messages.
use std::path::Path;

use super::super::{
    AgentControl,
    fail::{Fail, R, fail},
};
use crate::accounts::AccountStatus;
use crate::agent::{AdapterRegistry, BackendId, ResumeHandle};
use crate::agentctl::journal::bots::{BotRecord, ChatPin};
use crate::agentctl::runtime::{same_bot_cwd, saved_bot_chat};
use crate::schedules::rules::native_session_id;
use serde_json::{Value, json};

/// Only the room and connector integrations can allocate private conversations outside Home.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ChatPurpose {
    Home,
    Room,
    ConnectorThread,
}

fn reply(folder: &str, path: &str, handle: Option<&ResumeHandle>) -> Value {
    json!({"cwd":folder,"path":path,"resumeHandle":handle})
}

fn bot_folder(path: Option<&Path>, bot: &BotRecord) -> bool {
    path.and_then(Path::to_str)
        .is_some_and(|cwd| same_bot_cwd(cwd, &bot.folder))
}

pub(super) fn stored_native(profile: &Path, bot: &BotRecord, path: &str) -> Option<ResumeHandle> {
    if path.starts_with("momo-journal:") {
        let mut handle = crate::sessions::bot_journal_resume(profile, path)?;
        if !bot_folder(handle.cwd.as_deref(), bot) || !native_session_id(&handle.native_id) {
            return None;
        }
        handle.cwd = Some(bot.folder.clone().into());
        return Some(handle);
    }
    if !native_session_id(path) {
        return None;
    }
    let mut owned = crate::sessions::bot_chat_journals(profile, &bot.folder, path)
        .owned
        .into_iter();
    let found = owned.next()?;
    owned.next().is_none().then_some(found)
}

/// A pre-registry CLI journal is named by a hash. Its original provider id and account can
/// still be recovered from a window's saved descriptor, after checking the host and folder.
fn layout_handles(profile: &Path, bot: &BotRecord) -> Vec<ResumeHandle> {
    let file = profile.join("prefs.json");
    let Some(file) = file.to_str() else {
        return vec![];
    };
    let desktop = crate::prefs::get(file, "tabLayouts").ok().flatten();
    let web = crate::prefs::get(file, "webTabLayouts").ok().flatten();
    desktop
        .as_ref()
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .chain(
            web.as_ref()
                .and_then(Value::as_object)
                .into_iter()
                .flat_map(|windows| windows.values()),
        )
        .filter_map(|window| window["tabs"].as_array())
        .flatten()
        .filter(|tab| {
            tab["device"].is_null()
                && tab["cwd"]
                    .as_str()
                    .is_some_and(|cwd| same_bot_cwd(cwd, &bot.folder))
                && tab["openedBy"].is_null()
        })
        .filter_map(|tab| {
            serde_json::from_value::<ResumeHandle>(tab["resumeHandle"].clone())
                .ok()
                .filter(|h| tab["sessionPath"] == h.native_id && tab["backend"] == json!(h.backend))
        })
        .collect()
}

/// How agents' lists name a bot's Home: after its bot, whatever the chat's first title was,
/// following a rename (the owner's request, #251).
pub fn home_chat_title(bot: &str) -> String {
    format!("{bot} home chat")
}

impl AgentControl {
    /// An ordinary page can only resume a conversation in a bot folder. Account changes and
    /// the Home resolver register new native IDs before asking the pool to open them.
    pub fn bot_chat_would_be_new(&self, cwd: &str, session: Option<&str>) -> bool {
        use crate::agentctl::bot_folder::folder_key;
        let bots = self.bots();
        if cwd.is_empty() || bots.all().is_empty() {
            return false;
        }
        let key = folder_key(cwd);
        bots.all().iter().any(|bot| {
            folder_key(&bot.folder) == key
                && !session.is_some_and(|path| {
                    bot.has_session(path)
                        || bot.superseded_sessions.contains_key(path)
                        || bot
                            .workers
                            .iter()
                            .any(|w| w.device.is_none() && w.session == path)
                })
        })
    }

    /// This computer's open Homes read as their bot's home chat in every tool's view of the tabs.
    pub fn title_bot_homes(&self, tabs: &mut [crate::agentctl::service::types::ControlTab]) {
        let bots = self.bots();
        for tab in tabs
            .iter_mut()
            .filter(|tab| tab.device.as_deref().is_none_or(str::is_empty) && !tab.hidden)
        {
            let Some(path) = tab.session_path.as_deref() else {
                continue;
            };
            if let Some(bot) = bots
                .all()
                .iter()
                .find(|bot| bot.home.as_deref() == Some(path))
            {
                tab.title = home_chat_title(&bot.name);
            }
        }
    }

    /// Older model switches retained the tab but left Home pointing at the
    /// retired thread. Never infer a handoff from a chat's title or cwd alone.
    fn orphan_successor(&self, bot: &BotRecord, previous: &str) -> Option<ResumeHandle> {
        let state = self.host.state();
        if state
            .tabs
            .iter()
            .any(|tab| tab.device.is_none() && tab.session_path.as_deref() == Some(previous))
        {
            return None;
        }
        let calls = self.calls()?;
        let mut matches = state.tabs.iter().filter_map(|tab| {
            let handle = tab.native_handle.as_ref()?;
            (tab.device.is_none()
                && !tab.viewing
                && !tab.hidden
                && !tab.session_moved
                && tab.status.is_up()
                && same_bot_cwd(&tab.cwd, &bot.folder)
                && tab.opened_by_session.is_none()
                && state.parent_of(&tab.tab_id).is_none()
                && tab.bot_chat_id.as_ref().is_none_or(|id| id == &bot.id)
                && tab.session_path.as_ref() == Some(&handle.native_id)
                && tab.backend == Some(handle.backend)
                && !handle.is_worker()
                && calls.opened_from(previous, &tab.tab_id, &tab.former_ids))
            .then_some(handle)
        });
        let next = matches.next()?;
        matches.next().is_none().then(|| next.clone())
    }

    /// Move an installed replacement of a registered bot chat, including its
    /// workers. Only a replacement of this exact Home can move the pointer.
    /// Returns the actual target, including an id already confirmed by the lane.
    pub fn switched_home(
        &self,
        cwd: &str,
        previous: &str,
        path: &str,
        handle: Option<ResumeHandle>,
    ) -> Option<String> {
        if previous == path
            || path.is_empty()
            || match &handle {
                Some(h) => {
                    h.native_id != path
                        || h.backend == BackendId::Omp
                        || h.is_worker()
                        || h.cwd.as_deref().is_some_and(|folder| {
                            folder.to_str().is_none_or(|path| !same_bot_cwd(path, cwd))
                        })
                }
                None => !Path::new(path).is_absolute(),
            }
        {
            return None;
        }
        let mut bots = self.bots();
        let bot = bots
            .of_folder(cwd)
            .filter(|bot| bot.has_session(previous) && bot.moving.is_none())?;
        let id = bot.id.clone();
        let confirmed = bot.confirmed_target(path);
        let path = confirmed.as_deref().unwrap_or(path);
        if previous == path
            || bot.home.as_deref() == Some(path)
            || bots.all().iter().any(|b| b.id != id && b.has_session(path))
        {
            return None;
        }
        bots.change(&id, |bot| {
            // Preserve the opener relationship without changing the original file.
            bot.continue_session(previous, path);
            if bot.home.as_deref() == Some(previous) {
                bot.home = Some(path.to_owned());
                bot.home_handle = handle.map(|mut h| {
                    path.clone_into(&mut h.native_id);
                    h
                });
            }
        });
        drop(bots);
        self.promote_local_session(previous, path);
        self.bots_changed();
        Some(path.to_owned())
    }

    /// A history click names a specific native chat, including a former Home.
    pub fn saved_native_bot_chat(&self, id: &str, session: &str) -> R<Value> {
        let handle = self.saved_native_bot_handle(id, session)?;
        let folder = handle
            .cwd
            .as_ref()
            .and_then(|p| p.to_str())
            .ok_or_else(|| Fail::Tool("Bot conversation unavailable".into()))?;
        Ok(reply(folder, &handle.native_id, Some(&handle)))
    }

    pub(in crate::agentctl::service) fn saved_native_bot_handle(
        &self,
        id: &str,
        session: &str,
    ) -> R<ResumeHandle> {
        let bots = self.bots();
        let journal = session.starts_with("momo-journal:");
        let bot = bots
            .find(id)
            .filter(|b| b.id == id && b.moving.is_none() && (journal || b.has_session(session)))
            .ok_or_else(|| Fail::Tool("Unknown bot conversation".into()))?;
        let mut handle = bot
            .home_handle
            .as_ref()
            .filter(|h| !journal && h.native_id == session)
            .cloned()
            .or_else(|| stored_native(bots.profile()?, bot, session))
            .filter(|h| !journal || bot.has_session(&h.native_id) || bot.has_session(session))
            .filter(|h| {
                !journal
                    || !bots
                        .all()
                        .iter()
                        .any(|other| other.id != id && other.has_session(&h.native_id))
            })
            .ok_or_else(|| Fail::Tool("Bot conversation unavailable".into()))?;
        let state = self.host.state();
        if [session, &handle.native_id].into_iter().any(|path| {
            state.deleted_at_path(path, None).is_some()
                || crate::sessions::deleted::has_of(path, None, Some(handle.backend))
        }) {
            return fail("This bot conversation was deleted.");
        }
        if !journal
            && let Some(account) = handle.account_id()
            && !bots.profile().is_some_and(|profile| {
                crate::sessions::enabled_accounts(profile).get(account) == Some(&handle.backend)
            })
        {
            return fail("Bot conversation unavailable");
        }
        handle.cwd = Some(bot.folder.clone().into());
        Ok(handle)
    }

    /// The owner's Set as home chat: one of the bot's own chats becomes its Home, and the
    /// chat that was Home stays listed among its chats.
    pub async fn set_home_chat(&self, id: &str, path: &str) -> R<()> {
        let _lifecycle = self.bot_moves.read().await;
        let gate = self
            .bots()
            .home_gate(id)
            .ok_or_else(|| Fail::Tool("Bot unavailable".into()))?;
        let _home = gate.lock().await;
        let bot = self
            .bots()
            .find(id)
            .filter(|b| b.id == id && b.moving.is_none())
            .cloned()
            .ok_or_else(|| Fail::Tool("Bot unavailable".into()))?;
        if bot.home.as_deref() == Some(path) {
            return Ok(());
        }
        // A stale list cannot turn a pin back into a registered conversation.
        // Reopening that conversation or resolving Home performs that transition.
        if bot.superseded_sessions.contains_key(path)
            || (!bot.has_session(path) && !bot.chat_pins.iter().any(|pin| pin.path == path))
        {
            return fail("That chat is not one of this bot's chats.");
        }
        {
            let state = self.host.state();
            if state.deleted_at_path(path, None).is_some()
                || crate::sessions::deleted::has(path, None)
            {
                return fail("This bot conversation was deleted.");
            }
        }
        let handle = if Path::new(path).is_absolute() {
            None
        } else {
            let profile = self
                .bots()
                .profile()
                .map(Path::to_path_buf)
                .ok_or_else(|| Fail::Tool("Missing bot registry".into()))?;
            Some(
                stored_native(&profile, &bot, path)
                    .ok_or_else(|| Fail::Tool("Bot conversation unavailable".into()))?,
            )
        };
        self.bots()
            .change_peer(id, |b| {
                if let Some(old) = b.home.clone()
                    && !b.sessions.contains(&old)
                {
                    b.sessions.push(old);
                }
                b.home = Some(path.to_owned());
                b.home_handle = handle;
                // It is the bot's own chat from here on: its group asks the bot in another one.
                b.room_chats.retain(|chat| chat != path);
                if !b.sessions.iter().any(|known| known == path) {
                    b.sessions.push(path.to_owned());
                }
            })
            .map_err(Fail::Tool)?;
        self.bots_changed();
        Ok(())
    }

    pub async fn open_home_chat(&self, id: &str) -> R<Value> {
        self.open_chat(id, ChatPurpose::Home).await
    }

    /// A new chat of the bot for a group's room (`BotRecord.room_chats`): never its Home, also when it has none.
    pub(super) async fn open_room_chat(&self, id: &str) -> R<Value> {
        self.open_chat(id, ChatPurpose::Room).await
    }

    /// Whether `session` is some bot's home chat. What a person types there never leaves this computer for Slack.
    pub fn is_home_chat(&self, session: &str) -> bool {
        self.bots().all().iter().any(|bot| bot.is_home(session))
    }

    /// A connector thread's chat that became a bot's Home, by the person's pick or because the old Home is gone, is no
    /// longer that thread's: nothing typed there posts to it, and the thread's next ask opens a chat of its own.
    pub(super) fn release_home_threads(&self) {
        let schedules = self.bots().schedules_file();
        let Ok(file) = schedules else {
            return;
        };
        let mut chats = crate::schedules::thread_chats(&file);
        chats.retain(|chat| self.is_home_chat(chat));
        if !chats.is_empty() {
            crate::schedules::release_threads(&file, &chats);
        }
    }

    fn has_live_home(&self, bot: &BotRecord) -> bool {
        let state = self.host.state();
        bot.home.as_ref().is_some_and(|home| {
            state.deleted_at_path(home, None).is_none()
                && !crate::sessions::deleted::has(home, None)
        })
    }

    /// The chat a Slack thread's run wakes, in the folder of the bot whose connector it came through: `saved`, by the
    /// id its session goes by now, or a new chat beside the bot's Home when the thread has none, it is gone or it became
    /// the Home.
    pub async fn thread_chat(&self, folder: &str, saved: Option<&str>) -> R<String> {
        let (bot, profile) = {
            let bots = self.bots();
            let bot = bots
                .all()
                .iter()
                .find(|bot| same_bot_cwd(&bot.folder, folder))
                .cloned()
                .ok_or_else(|| Fail::Tool("The bot of this connector is gone.".into()))?;
            let profile = bots.profile().map(Path::to_path_buf);
            (
                bot,
                profile.ok_or_else(|| Fail::Tool("Missing bot registry".into()))?,
            )
        };
        if let Some(saved) = saved {
            let chat = crate::sessions::wake_session(&profile, saved)
                .await
                .map_err(|error| Fail::Tool(error.message))?;
            let state = self.host.state();
            let gone = state.deleted_at_path(&chat, None).is_some()
                || crate::sessions::deleted::has(&chat, None);
            let kept = self.chat_tab(&chat).is_some()
                || if native_session_id(&chat) {
                    stored_native(&profile, &bot, &chat).is_some()
                } else {
                    Path::new(&chat).is_file()
                };
            if kept && !gone && !self.is_home_chat(saved) && !self.is_home_chat(&chat) {
                return Ok(chat);
            }
        }
        // The first chat of a bot without a Home becomes its Home: that one is never a thread's.
        if !self.has_live_home(&bot) {
            self.open_home_chat(&bot.id).await?;
        }
        let made = self
            .open_chat(&bot.id, ChatPurpose::ConnectorThread)
            .await?;
        let chat = made["path"]
            .as_str()
            .ok_or_else(|| Fail::Tool(format!("{} could not open a chat.", bot.name)))?;
        // No journal names a provider's new chat yet: its tab is opened with the handle made for it.
        let handle = Some(&made["resumeHandle"]).filter(|handle| !handle.is_null());
        self.reach_chat(chat, handle).await?;
        Ok(chat.to_owned())
    }

    async fn open_chat(&self, id: &str, purpose: ChatPurpose) -> R<Value> {
        let home = purpose == ChatPurpose::Home;
        // Folder moves and deletion need exclusive access. Unrelated Homes may resolve concurrently.
        let _lifecycle = self.bot_moves.read().await;
        let gate = self
            .bots()
            .home_gate(id)
            .ok_or_else(|| Fail::Tool("Bot unavailable".into()))?;
        let _home = gate.lock().await;
        let mut bot = self
            .bots()
            .find(id)
            .filter(|b| b.id == id && b.moving.is_none())
            .cloned()
            .ok_or_else(|| Fail::Tool("Bot unavailable".into()))?;
        let profile = self
            .bots()
            .profile()
            .map(Path::to_path_buf)
            .ok_or_else(|| Fail::Tool("Missing bot registry".into()))?;
        // A crash can also leave both a provisional Home and its confirmed CLI
        // journal in the registry. A unique journal link takes precedence.
        if home
            && let Some(previous) = bot.home.as_deref()
            && !crate::sessions::deleted::has(previous, None)
            && self.host.state().deleted_at_path(previous, None).is_none()
        {
            let confirmed = if crate::agent::journal::is_pending_native_id(previous) {
                crate::sessions::confirmed_handle(
                    &profile,
                    bot.home_handle.as_ref().map(|h| h.backend),
                    previous,
                )
                .await
                .map_err(|e| Fail::Tool(e.message))?
                .filter(|next| {
                    bot_folder(next.cwd.as_deref(), &bot)
                        && bot.home_handle.as_ref().is_none_or(|old| {
                            old.native_id == previous
                                && old.compatible_with_account(next.account_id())
                        })
                })
            } else {
                None
            };
            if let Some(mut next) = confirmed.or_else(|| self.orphan_successor(&bot, previous))
                && !crate::sessions::deleted::has(&next.native_id, None)
                && self
                    .host
                    .state()
                    .deleted_at_path(&next.native_id, None)
                    .is_none()
            {
                let path = next.native_id.clone();
                next.cwd.get_or_insert_with(|| bot.folder.clone().into());
                self.switched_home(&bot.folder, previous, &path, Some(next));
                bot = self.bot_named(id)?;
            }
        }
        let mut pin = None;
        let mut resolved = None;
        if home {
            let state = self.host.state();
            for path in bot
                .home
                .iter()
                .chain(
                    state
                        .tabs
                        .iter()
                        .filter(|tab| {
                            tab.device.is_none()
                                && same_bot_cwd(&tab.cwd, &bot.folder)
                                && tab.bot_chat_id.as_deref() == Some(id)
                        })
                        .filter_map(|tab| tab.session_path.as_ref()),
                )
                .chain(bot.sessions.iter().rev())
                .chain(bot.chat_pins.iter().rev().map(|p| &p.path))
            {
                if bot.is_room_chat(path)
                    || bot.superseded(path, Some(&profile), Some(&state))
                    || state.deleted_at_path(path, None).is_some()
                    || crate::sessions::deleted::has(path, None)
                {
                    continue;
                }
                let handle = if Path::new(path).is_absolute() {
                    // A replacement can already own a tab before stock writes
                    // its file. Reuse that tab without minting a grant or a pin.
                    let held = bot.superseded_sessions.values().any(|id| id == path)
                        && bot.held_chat(&state, path).is_some();
                    if !held && !saved_bot_chat(&self.bots(), &state, &bot, path) {
                        continue;
                    }
                    None
                } else if let Some(h) = bot
                    .home_handle
                    .as_ref()
                    .filter(|h| !path.starts_with("momo-journal:") && h.native_id == *path)
                {
                    let mut handle = h.clone();
                    handle.cwd = Some(bot.folder.clone().into());
                    Some(handle)
                } else if let Some(h) = stored_native(&profile, &bot, path) {
                    Some(h)
                } else if path.starts_with("momo-journal:") {
                    continue;
                } else if let Some(tab) = state.tabs.iter().find(|t| {
                    t.device.is_none()
                        && same_bot_cwd(&t.cwd, &bot.folder)
                        && t.session_path.as_ref() == Some(path)
                }) {
                    tab.backend.filter(|b| *b != BackendId::Omp).map(|b| {
                        let mut handle = ResumeHandle::new(b, path);
                        handle.cwd = Some(bot.folder.clone().into());
                        handle
                    })
                } else {
                    continue;
                };
                let session = handle.as_ref().map_or(path, |h| &h.native_id);
                if session != path
                    && (bot.is_room_chat(session)
                        || state.deleted_at_path(session, None).is_some()
                        || crate::sessions::deleted::has(session, None))
                {
                    continue;
                }
                resolved = Some((session.clone(), handle));
                break;
            }
        }
        // A Direct API file is itself its recoverable id. Old CLI journals are hashes: use their
        // provider id from the registry or a live tab, never pass a filename hash to a provider.
        if home && resolved.is_none() {
            let state = self.host.state();
            let store = crate::agent::journal::JournalStore::new(profile.join("agent-journals"));
            let mut newest: Option<(Option<std::time::SystemTime>, String, ResumeHandle)> = None;
            let mut layouts = None;
            let mut unnamed = false;
            for id in store.list_ids().map_err(|e| Fail::Tool(e.to_string()))? {
                let Some(header) = store.header(&id).map_err(|e| Fail::Tool(e.to_string()))? else {
                    continue;
                };
                if !bot_folder(header.cwd.as_deref(), &bot) {
                    continue;
                }
                let handle = match header.backend {
                    BackendId::DirectApi(_) => ResumeHandle::new(
                        header.backend,
                        crate::agent::journal::format_direct_resume_id(&id),
                    ),
                    BackendId::ProviderCli(_) => {
                        let matches = |native: &str| {
                            AdapterRegistry::journal_id(header.backend, native).as_ref()
                                == Some(&id)
                        };
                        if let Some(native) = header
                            .metadata
                            .get("catalogNativeId")
                            .filter(|id| matches(id))
                        {
                            ResumeHandle::new(header.backend, native)
                        } else if let Some(handle) = layouts
                            .get_or_insert_with(|| layout_handles(&profile, &bot))
                            .iter()
                            .find(|h| h.backend == header.backend && matches(&h.native_id))
                        {
                            let mut recovered =
                                ResumeHandle::new(handle.backend, &handle.native_id);
                            if let Some(account) = handle.account_id() {
                                recovered.set_account_id(account);
                            }
                            recovered
                        } else {
                            unnamed = true;
                            continue;
                        }
                    }
                    BackendId::Omp => continue,
                };
                let path = handle.native_id.clone();
                if bot.is_room_chat(&path)
                    || bot.superseded(&path, Some(&profile), Some(&state))
                    || state.deleted_at_path(&path, None).is_some()
                    || crate::sessions::deleted::has(&path, None)
                    || self
                        .bots()
                        .all()
                        .iter()
                        .any(|other| other.id != bot.id && other.has_session(&path))
                {
                    continue;
                }
                let modified = store
                    .path_for(&id)
                    .ok()
                    .and_then(|file| file.metadata().ok()?.modified().ok());
                if newest
                    .as_ref()
                    .is_none_or(|key| (modified, &path) > (key.0, &key.1))
                {
                    let mut handle = handle;
                    handle.cwd = Some(bot.folder.clone().into());
                    if let Some(account) = header.metadata.get("accountId") {
                        handle.set_account_id(account);
                    }
                    newest = Some((modified, path, handle));
                }
            }
            if newest.is_none() && unnamed {
                return fail(
                    "A saved provider chat has no surviving provider session ID. Its original provider identity is required to resume it.",
                );
            }
            resolved = newest.map(|(_, path, h)| (path, Some(h)));
        }
        // A saved or open Home can outlive its account. Open that exact conversation in the pool:
        // its waiting tab can still show history and transfer it on a verified model selection.
        let registry = crate::accounts::registry_for_dir(&profile);
        let mut accounts = registry.list().map_err(Fail::Tool)?.accounts;
        accounts.retain(|a| a.enabled);
        let has_ready = accounts.iter().any(|a| a.status == AccountStatus::Ready);
        let mut displaced = None;
        if let Some((path, handle)) = &resolved {
            let backend = handle.as_ref().map_or(BackendId::Omp, |h| h.backend);
            let mut owners = accounts
                .iter()
                .filter(|a| {
                    a.backend == backend
                        && handle
                            .as_ref()
                            .is_none_or(|h| h.compatible_with_account(Some(&a.id)))
                })
                .peekable();
            let unavailable = if owners.peek().is_some() {
                // The existing fallback for a missing executable is independent of a removed login.
                has_ready && owners.all(|a| a.status == AccountStatus::BinaryMissing)
            } else {
                !Path::new(path).is_absolute() && stored_native(&profile, &bot, path).is_none()
            };
            if unavailable && self.chat_tab(path).is_none() {
                displaced = resolved.take().map(|(path, _)| (path, backend));
            }
        }
        let (path, handle) = if let Some(found) = resolved {
            found
        } else {
            if bot.paused {
                return fail("This bot is paused.");
            }
            let orchestration = registry.orchestration_get().map_err(Fail::Tool)?.config;
            // Prefer a ready replacement. If every account needs attention, let its own
            // adapter report why instead of claiming that no account is connected.
            if has_ready {
                accounts.retain(|a| a.status == AccountStatus::Ready);
            }
            let backend = displaced
                .as_ref()
                .map(|(_, backend)| *backend)
                .or(bot.backend)
                .filter(|b| accounts.iter().any(|a| a.backend == *b))
                .or_else(|| {
                    crate::agent::default_backend::resolve_default_backend_from_accounts(
                        profile
                            .to_str()
                            .and_then(crate::agent::default_backend::selected_agent_backend),
                        &accounts,
                        Some(&orchestration),
                    )
                });
            let chosen = if purpose == ChatPurpose::Room || home {
                self.group_account(&bot)?
            } else {
                None
            };
            let account = accounts
                .iter()
                .filter(|a| {
                    chosen
                        .as_ref()
                        .map_or(Some(a.backend) == backend, |id| id == &a.id)
                })
                .min_by_key(|a| {
                    orchestration
                        .default_coordinator
                        .as_ref()
                        .is_none_or(|c| c.account_id != a.id)
                })
                .ok_or_else(|| Fail::Other {
                    code: Some("needs_account".into()),
                    message: "No account connected. Add an account to start a session.".into(),
                })?;
            match account.backend {
                BackendId::Omp => {
                    // Older profiles may have a transcript but no bot session pointers. A recovered stock file is
                    // ordinary; only the newly minted chat below receives a dedicated bot pin.
                    let previous = if !home || displaced.is_some() {
                        None
                    } else {
                        let state = self.host.state();
                        let mut rows: Vec<crate::agentctl::service::types::StoredSession> =
                            self.host.stock_home(&bot.folder, true).await?;
                        rows.sort_by(|a, b| b.modified.cmp(&a.modified).then(a.path.cmp(&b.path)));
                        rows.into_iter().find(|row| {
                            row.device.is_none()
                                && !bot.is_room_chat(&row.path)
                                && !bot.superseded(&row.path, Some(&profile), Some(&state))
                                && same_bot_cwd(&row.cwd, &bot.folder)
                                && row.bot_chat_id.as_ref().is_none_or(|owner| owner == id)
                                && !self
                                    .bots()
                                    .all()
                                    .iter()
                                    .any(|other| other.id != id && other.has_session(&row.path))
                                && state.deleted_at_path(&row.path, None).is_none()
                                && state.deleted_local_id(&row.id).is_none()
                                && !crate::sessions::deleted::has(&row.path, None)
                                && crate::agentctl::runtime::saved_stock_identity(
                                    &row.path,
                                    &row.id,
                                    &bot.folder,
                                )
                        })
                    };
                    if let Some(row) = previous {
                        (row.path, None)
                    } else {
                        let fresh: ChatPin = self.host.stock_home(&bot.folder, false).await?;
                        let path = fresh.path.clone();
                        pin = Some(fresh);
                        (path, None)
                    }
                }
                backend => {
                    let mut h = match backend {
                        BackendId::DirectApi(_) => {
                            crate::agent::backends::direct_api::new_journal_uuid_v4()
                                .map(|id| ResumeHandle::new(backend, format!("direct:{id}")))
                        }
                        _ => crate::agent::journal::new_pending_handle(backend),
                    }
                    .map_err(|e| Fail::Tool(e.to_string()))?;
                    h.cwd = Some(bot.folder.clone().into());
                    h.set_account_id(&account.id);
                    (h.native_id.clone(), Some(h))
                }
            }
        };
        if !home {
            self.bots()
                .change_peer(id, |b| {
                    if purpose == ChatPurpose::Room {
                        b.room_chats.push(path.clone());
                        if b.group_model.is_some() {
                            b.model_due.push(path.clone());
                        }
                    }
                    if !b.sessions.contains(&path) {
                        b.sessions.push(path.clone());
                    }
                    if let Some(pin) = pin {
                        b.chat_pins.push(pin);
                    }
                })
                .map_err(Fail::Tool)?;
            self.bots_changed();
        } else if bot.home.as_ref() != Some(&path) || bot.home_handle != handle {
            self.bots()
                .change_peer(id, |b| {
                    if let Some((old, _)) = displaced
                        && !b.sessions.contains(&old)
                    {
                        b.sessions.push(old);
                    }
                    b.superseded_sessions.remove(&path);
                    if b.home.as_ref() != Some(&path)
                        && b.group_model.is_some()
                        && !b.owes_model(&path)
                    {
                        b.model_due.push(path.clone());
                    }
                    b.home = Some(path.clone());
                    b.home_handle = handle.clone();
                    if !b.sessions.contains(&path) {
                        b.sessions.push(path.clone());
                    }
                    if let Some(pin) = pin {
                        if let Some(peer) = &mut b.peer_create {
                            peer.session_id = Some(pin.id.clone());
                        }
                        b.chat_pins.push(pin);
                    }
                })
                .map_err(Fail::Tool)?;
            self.bots_changed();
        }
        Ok(reply(&bot.folder, &path, handle.as_ref()))
    }
}
