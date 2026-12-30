//! The bots (`src/shared/bots.ts` `Bot`; the owner's decision of 25 Nov 2026, Orca's local-first bot model on stock omp
//! sessions): a bot is a folder on this computer whose sessions are its chats, its home chat the one this record
//! names. Kept in `<userData>/bots.json` (mode 0o600, one JSON array, written whole on every change).
//!
//! What the record does not hold is read when the state is listed: `specialty` from the folder's `SOUL.md`
//! (`specialty`), the open items and the Needs-you count from `items.rs`.

pub(crate) mod avatar;
mod ownership;
pub mod peer;
pub mod receipt;

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[cfg(test)]
use super::read_array;
use super::write_text;
use crate::agentctl::runtime::same_bot_cwd;
use crate::agentctl::service::host::HostState;

/// Days an open item may go untouched before it reads as stale, unless the bot says otherwise (`ITEM_STALE_DAYS`).
pub const STALE_DAYS: f64 = 7.0;
/// How long a bot's specialty is, at most (`Bot.specialty`).
pub const SPECIALTY_CHARS: usize = 120;

/// One bot (`Bot` without its read-time `specialty`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BotRecord {
    pub id: String,
    pub name: String,
    /// Absent on legacy bots, whose original face is still drawn from the id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avatar_color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avatar_shape: Option<String>,
    /// Absolute folder its chats run in.
    pub folder: String,
    /// A folder picked by the owner is never managed, even if it is inside the bots root.
    /// Older versions did not record this distinction.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub managed_folder: Option<bool>,
    /// A paused transfer with no destination project must be explicitly rebound.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub needs_project: Option<bool>,
    /// A replacement at the same path is not the directory Momo created.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder_identity: Option<String>,
    /// Its home chat's session file; None until its first chat.
    pub home: Option<String>,
    /// Account-bound native home. Only the host resolves it for an open request.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub home_handle: Option<crate::agent::ResumeHandle>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub creation_receipt: Option<receipt::CreationReceipt>,
    /// Local proof of this registry commit, independent of later bot edits.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ownership_receipt: Option<String>,
    /// Host-private creation record. Only `peerPending` is included in bot state.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peer_create: Option<peer::PeerCreate>,
    /// Local Bots launches only. Folder observations and delivery routes do not supply these stock IDs.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub chat_pins: Vec<ChatPin>,
    /// Session files of its chats on this computer, oldest first.
    pub sessions: Vec<String>,
    /// Host-only links from replaced files or ids to the current conversation.
    /// A stale tab or a stock scan can still report an old file after relaunch.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub superseded_sessions: BTreeMap<String, String>,
    /// Those of its chats that answer in a bot group's room (`work/room_runs.rs`), under every id they had. None of
    /// them ever becomes its Home by itself, also once the group is gone.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub room_chats: Vec<String>,
    pub paused: bool,
    #[serde(default, deserialize_with = "crate::agent::journal::read_model")]
    pub model: Option<String>,
    /// Optional execution backend override; `None` runs its chats on the account pool's default (`effective_backend`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<crate::agent::BackendId>,
    /// `model` and `backend` are what the owner picked for a whole group (`service/work/room_model.rs`): the rest of
    /// that pick. Gone, with that backend, once anything else sets the model.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_model: Option<GroupModel>,
    /// The Home and room chats that still need the pick before their next turn.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub model_due: Vec<String>,
    pub auto_approve: bool,
    /// Paired devices (by id) whose agents may message it.
    pub reach: Vec<String>,
    /// New bots accept messages from authenticated peers until the owner sets a reach list.
    /// Older journals have no marker: preserve their list, including an explicit empty list.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub all_paired: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub legacy_peer_request: Option<String>,
    /// None = never stale.
    pub stale_days: Option<f64>,
    /// The approval mode (`tools.approvalMode`) its chats start in; None starts them as any chat.
    pub chat_approval: Option<String>,
    /// Every linked worker, oldest first. The page shows only the newest `WORKERS_KEPT`.
    pub workers: Vec<BotWorker>,
    /// Project folders whose skills its chats load besides its own.
    pub skill_projects: Vec<String>,
    /// The host MCP servers (their names in this computer's MCP config) its chats may use; None = every one, the
    /// default and every record from before the setting. The owner's alone (`hostMcp` of `BotsRequest` `update`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_mcp: Option<Vec<String>>,
    /// A move of its folder under way, saved before the directory is renamed (`bot_move.rs`).
    pub moving: Option<FolderMove>,
    /// The rename record: the name it had before a rename whose folder has not followed yet (`bot_move.rs`).
    pub renamed_from: Option<String>,
    pub created_at: String,
    /// The newest item event the owner had seen when they last opened its Items tab (`itemsOpened`): a row changed
    /// by anyone else since reads as new.
    pub items_seen: u64,
    /// Its first run lasts (set at create, `service/work/bot_first_run.rs`): its home chat is sent the kickoff and
    /// carries the first-run rules until the owner's first turn there ends; never ended by `SOUL.md`.
    pub first_run: bool,
    /// The first message Momo sends its home chat when it is not the plain one: a template's or an import's.
    pub kickoff: Option<String>,
    /// The mail ids (send fingerprints) of the kickoffs sent to its home chat, oldest first.
    pub kickoffs: Vec<String>,
    /// The newest kickoff's turn ended without a word: its page offers Try again.
    pub kickoff_silent: bool,
}

/// What a group's pick says beside the model and its backend (`BotRecord.group_model`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GroupModel {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sub_provider: Option<String>,
    /// A level the model offers, or `auto`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChatPin {
    pub path: String,
    pub id: String,
}

/// A bot's folder moving from `from` to `to` (`BotRecord.moving`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FolderMove {
    /// Set until the directory has moved and before any journal or preference can change.
    /// A crash with this bit and the original directory intact needs no metadata rollback.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub pending_rename: bool,
    /// Only references observed before the rename are eligible for rollback.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bindings: Option<Box<FolderBindings>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sessions: Option<std::collections::HashMap<String, String>>,
    pub from: String,
    pub to: String,
}

/// Keep the original workspace paths, never the launch options, credentials or
/// complete MCP definitions. Server keys are digests of their names.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FolderBindings {
    pub launch_profiles: BTreeMap<String, BTreeMap<String, String>>,
    pub user_mcp: BTreeMap<String, String>,
    pub project_mcp: BTreeMap<String, String>,
}

/// Host MCP servers one bot may be allowed, at most.
pub const HOST_MCP_MAX: usize = 64;
/// The longest MCP server name (`extensions.install_mcp`'s bound).
pub const HOST_MCP_NAME_MAX: usize = 80;

/// The owner's `hostMcp`: null = every host server, a list = only those (trimmed, each once, in the given order).
/// A name with a control character, a path separator or past `HOST_MCP_NAME_MAX` is refused, never cut.
pub fn host_mcp_of(value: &serde_json::Value) -> Result<Option<Vec<String>>, String> {
    let list = match value {
        serde_json::Value::Null => return Ok(None),
        serde_json::Value::Array(list) => list,
        _ => return Err("hostMcp is a list of MCP server names, or null for every one.".into()),
    };
    let mut names: Vec<String> = Vec::new();
    for entry in list {
        let Some(name) = entry
            .as_str()
            .map(str::trim)
            .filter(|name| !name.is_empty())
        else {
            return Err("hostMcp names are non-empty text.".into());
        };
        if name.chars().count() > HOST_MCP_NAME_MAX
            || name
                .chars()
                .any(|c| c.is_control() || c == '/' || c == '\\')
        {
            return Err(format!("{name:?} is not an MCP server name."));
        }
        if !names.iter().any(|known| known == name) {
            names.push(name.to_owned());
        }
    }
    if names.len() > HOST_MCP_MAX {
        return Err(format!("A bot takes {HOST_MCP_MAX} MCP servers at most."));
    }
    Ok(Some(names))
}

/// Workers shown in the bot's state.
pub const WORKERS_KEPT: usize = 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkerOrigin {
    Opened,
    Handed,
    /// A parent snapshot (including reopen or switching conversations), never proof of creation.
    Observed,
}

/// One session a bot's chat opened or was handed (Orca's `bot-work-store.ts` link from a bot's chat to its worker):
/// a link only; what it does now is read from the live tabs.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BotWorker {
    /// Its session file, else its tab id until it has one.
    pub session: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    /// Only a fresh spawn or an explicit hand sets this; a parent link proves neither.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<WorkerOrigin>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opened_by_session: Option<String>,
    pub title: String,
    pub cwd: String,
    /// Its worktree's branch.
    pub branch: Option<String>,
    /// When the bot was first seen with it (ISO).
    pub since: String,
}

impl BotRecord {
    /// The backend its chats run on: its own `backend` when the owner set one; else the account pool's default as every
    /// new chat resolves it (`resolve_default_backend_from_accounts`: the orchestration's default coordinator's enabled
    /// account, the `defaultAgentBackend` preference `selected` when an enabled account has it, the first enabled
    /// account), so omp only when omp is what the owner set up. None while no account is enabled: nothing is assumed.
    pub fn effective_backend(
        &self,
        selected: Option<crate::agent::BackendId>,
        accounts: &[crate::accounts::RegisteredAccount],
        orchestration: Option<&crate::accounts::OrchestrationConfig>,
    ) -> Option<crate::agent::BackendId> {
        self.backend.or_else(|| {
            crate::agent::default_backend::resolve_default_backend_from_accounts(
                selected,
                accounts,
                orchestration,
            )
        })
    }

    pub fn undecided_reach(&self) -> bool {
        self.all_paired.is_none() && self.reach.is_empty()
    }

    fn apply_change(&mut self, change: impl FnOnce(&mut Self)) {
        let previous = self.model.clone();
        change(self);
        // An explicit clear is valid. Ignore unresolved selectors even in a combined reach update.
        if self
            .model
            .as_deref()
            .is_some_and(|m| crate::agent::concrete_model(m).is_none())
        {
            self.model = previous;
        } else if self.model != previous && self.group_model.take().is_some() {
            // Set by something else than a group's pick (`pick_group_model`): that ends the pick.
            self.backend = None;
            self.model_due.clear();
        }
    }

    /// A model pick follows a renamed Home, without ever making it a destination for room mail.
    pub(crate) fn model_chat(&self, chat: &str) -> Option<String> {
        let now = self
            .superseded_sessions
            .get(chat)
            .map_or(chat, String::as_str);
        (self.is_home(now) || self.is_room_chat(now)).then(|| now.to_owned())
    }

    pub fn owes_model(&self, chat: &str) -> bool {
        let named = |due: &String| self.model_chat(due).as_deref() == Some(chat);
        self.group_model.is_some() && self.model_due.iter().any(named)
    }

    /// The provider changed the id of this conversation. Keep its position and
    /// children, including workers that are not open on this launch.
    pub(crate) fn continue_session(&mut self, old: &str, current: &str) {
        if old == current {
            return;
        }
        // A → B → A makes A live again. Keep every predecessor pointing
        // directly at the current id, even across repeated switches.
        self.superseded_sessions.remove(current);
        for target in self.superseded_sessions.values_mut() {
            if target == old {
                current.clone_into(target);
            }
        }
        self.superseded_sessions
            .insert(old.to_owned(), current.to_owned());
        if self.is_room_chat(old) && !self.is_room_chat(current) {
            self.room_chats.push(current.to_owned());
        }
        let mut found = false;
        self.sessions.retain_mut(|path| {
            if path != old && path != current {
                return true;
            }
            if found {
                return false;
            }
            *path = current.to_owned();
            found = true;
            true
        });
        if !found {
            self.sessions.push(current.to_owned());
        }
        for worker in &mut self.workers {
            if worker.opened_by_session.as_deref() == Some(old) {
                worker.opened_by_session = Some(current.to_owned());
            }
        }
    }

    /// Whether `session` is its chat for a bot group's room.
    pub fn is_room_chat(&self, session: &str) -> bool {
        self.room_chats.iter().any(|known| known == session)
    }

    /// Its chat for a group's room that was named `chat`, as it is named now. None when it is no such chat, also once it
    /// is the home chat.
    pub fn room_chat(&self, chat: &str) -> Option<String> {
        let now = self
            .superseded_sessions
            .get(chat)
            .map_or(chat, String::as_str);
        (self.is_room_chat(now) && self.home.as_deref() != Some(now)).then(|| now.to_owned())
    }

    /// A room chat whose provider has not told its real id yet: a chat seen now may be that one.
    fn room_chat_unnamed(&self) -> bool {
        self.room_chats.iter().any(|chat| {
            crate::agent::journal::is_pending_native_id(chat)
                && !self.superseded_sessions.contains_key(chat)
        })
    }

    /// Whether `session` names the bot's home chat: its file, its provider id, or the id it went by before that one.
    pub fn is_home(&self, session: &str) -> bool {
        use crate::agentctl::service::host::canonical_local_path_key as key;
        let home = |name: &str| {
            self.home.as_deref().is_some_and(|home| {
                home == name
                    || (Path::new(home).is_absolute()
                        && Path::new(home).file_name() == Path::new(name).file_name()
                        && key(home) == key(name))
            }) || (self.home.is_some()
                && self
                    .home_handle
                    .as_ref()
                    .is_some_and(|handle| handle.native_id == name))
        };
        home(session)
            || self
                .superseded_sessions
                .get(session)
                .is_some_and(|current| home(current))
    }

    /// Whether `session` is one of its chats.
    pub fn has_session(&self, session: &str) -> bool {
        self.home.as_deref() == Some(session) || self.sessions.iter().any(|known| known == session)
    }

    pub(crate) fn held_chat<'a>(&self, state: &'a HostState, path: &str) -> Option<&'a str> {
        state
            .tabs
            .iter()
            .find(|tab| {
                tab.device.is_none()
                    && !tab.agent_worker
                    && tab.bot_chat_id.as_ref().is_none_or(|id| id == &self.id)
                    && tab.session_path.as_deref() == Some(path)
                    && same_bot_cwd(&tab.cwd, &self.folder)
            })
            .map(|tab| tab.tab_id.as_str())
    }

    /// An alias requires a local tab or a stored target. Never read the transcript
    /// or grant access on the strength of this check.
    pub(crate) fn live_alias_target(
        &self,
        profile: Option<&Path>,
        state: Option<&HostState>,
        path: &str,
    ) -> bool {
        use crate::agent::{
            AdapterRegistry, BackendId, journal, registry::DEFAULT_PREFERENCE_ORDER,
        };
        if let Some(state) = state {
            if state.deleted_at_path(path, None).is_some() {
                return false;
            }
            if self.held_chat(state, path).is_some() {
                return true;
            }
        }
        if Path::new(path).is_absolute() {
            return Path::new(path).is_file();
        }
        let Some(profile) = profile else { return false };
        let store = journal::JournalStore::new(profile.join("agent-journals"));
        if path.starts_with("direct:") {
            return store
                .exists(journal::parse_direct_journal_id(path))
                .unwrap_or(false);
        }
        DEFAULT_PREFERENCE_ORDER.iter().any(|&backend| {
            matches!(backend, BackendId::ProviderCli(_))
                && AdapterRegistry::journal_id(backend, path)
                    .is_some_and(|id| store.exists(&id).unwrap_or(false))
        })
    }

    pub(crate) fn superseded(
        &self,
        path: &str,
        profile: Option<&Path>,
        state: Option<&HostState>,
    ) -> bool {
        self.superseded_sessions.get(path).is_some_and(|target| {
            self.has_session(target) && self.live_alias_target(profile, state, target)
        })
    }

    /// A provider can confirm its provisional id before the pool installs the lane.
    pub(crate) fn confirmed_target(&self, path: &str) -> Option<String> {
        crate::agent::journal::is_pending_native_id(path)
            .then(|| self.superseded_sessions.get(path))
            .flatten()
            .filter(|id| self.has_session(id))
            .cloned()
    }

    /// Whether its chats may use the host MCP server `server` (a name as this computer's MCP config holds it).
    pub fn host_mcp_allows(&self, server: &str) -> bool {
        self.host_mcp
            .as_ref()
            .is_none_or(|allowed| allowed.iter().any(|name| name == server))
    }
}

/// The registry.
#[derive(Clone, Deserialize)]
pub struct BotStorage {
    root: String,
    file: PathBuf,
}

/// One authoritative local registry read per session list or window restore. An unreadable
/// registry cannot confirm deletion. A remote descriptor is checked only on its own host.
pub struct BotFolders {
    // One canonicalization per distinct cwd in a list or layout read.
    keys: std::cell::RefCell<std::collections::HashMap<String, String>>,
    /// The managed bots folders (`paths::managed_bot_roots`): the root a new bot goes to, and beside it the legacy one.
    roots: Vec<String>,
    folders: std::collections::HashMap<String, String>,
    chats: std::collections::HashMap<String, String>,
    homes: std::collections::HashMap<String, NativeHome>,
}

struct NativeHome {
    name: String,
    folder: String,
    path: String,
    backend: Option<crate::agent::BackendId>,
}

impl BotStorage {
    /// The registry's records as its file holds them; None when it cannot be read, so an
    /// unreadable registry never confirms that a chat is a bot's.
    pub fn records(&self) -> Option<Vec<BotRecord>> {
        Self::records_at(&self.file)
    }

    pub(crate) fn records_at(file: &Path) -> Option<Vec<BotRecord>> {
        match std::fs::read(file) {
            Ok(bytes) => serde_json::from_slice(&bytes).ok(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(Vec::new()),
            Err(_) => None,
        }
    }

    pub fn load(self) -> Option<BotFolders> {
        use crate::agentctl::service::host::canonical_local_path_key as key;
        let bots = self.records()?;
        let mut known = BotFolders {
            keys: Default::default(),
            roots: managed_bot_root_keys(&self.root),
            folders: Default::default(),
            chats: Default::default(),
            homes: Default::default(),
        };
        // A bot folder in a managed bots folder reached through a link (`paths::bot_folder_through_link`) owns no row
        // by its folder: its key is wherever the link leads.
        let root = std::path::Path::new(&self.root);
        let mut own_folder = |folder: &str, id: &str| {
            if !crate::paths::bot_folder_through_link(root, std::path::Path::new(folder)) {
                known.folders.insert(key(folder), id.to_owned());
            }
        };
        for bot in &bots {
            own_folder(&bot.folder, &bot.id);
            if let Some(moving) = &bot.moving {
                own_folder(&moving.from, &bot.id);
                own_folder(&moving.to, &bot.id);
            }
        }
        for bot in bots {
            for path in bot
                .home
                .iter()
                .chain(&bot.sessions)
                .chain(bot.chat_pins.iter().map(|pin| &pin.path))
            {
                known.chats.insert(path.clone(), bot.id.clone());
            }
            if let Some(path) = bot.home {
                known.homes.insert(
                    bot.id,
                    NativeHome {
                        name: bot.name,
                        folder: bot.folder,
                        path,
                        backend: bot.home_handle.map(|h| h.backend),
                    },
                );
            }
        }
        Some(known)
    }
}

/// The path keys of the bots folders a bots root manages (`paths::managed_bot_roots`), the root's own first. One
/// reached through a link from the home folder down (`paths::real_bots_root`), or missing, manages nothing.
pub fn managed_bot_root_keys(root: &str) -> Vec<String> {
    use crate::agentctl::service::host::canonical_local_path_key as key;
    crate::paths::managed_bot_roots(std::path::Path::new(root))
        .iter()
        .filter(|each| crate::paths::real_bots_root(each).is_ok())
        .map(|each| key(&each.to_string_lossy()))
        .collect()
}

/// Both keys have already been canonicalized on the owning computer.
pub fn below_bots_root(key: &str, root: &str) -> bool {
    let separator = if root.starts_with('/') { '/' } else { '\\' };
    key.strip_prefix(root).is_some_and(|tail| {
        !tail.is_empty() && (root.ends_with(separator) || tail.starts_with(separator))
    })
}

impl BotFolders {
    /// Membership of a bot folder alone never identifies its Home. The registry
    /// can name the journal itself, or the provider id that derives that journal.
    pub(crate) fn native_home(
        &self,
        id: &str,
        cwd: &str,
        header: &crate::agent::journal::JournalHeader,
        reference: &str,
    ) -> Option<(&str, &str)> {
        let (id, home) = self.homes.get_key_value(id)?;
        if home.backend.is_some_and(|b| b != header.backend)
            || !crate::agentctl::runtime::same_bot_cwd(cwd, &home.folder)
            || (home.path != reference
                && crate::agent::AdapterRegistry::journal_id(header.backend, &home.path).as_deref()
                    != Some(&header.journal_id))
        {
            return None;
        }
        Some((id, &home.name))
    }

    /// The registry names `path` as a chat of bot `id`.
    pub fn has_chat(&self, id: &str, path: &str) -> bool {
        self.chats.get(path).is_some_and(|owner| owner == id)
    }

    /// Some(Some(id)) is a registered chat, Some(None) a confirmed orphan, None an ordinary row.
    pub fn owner(
        &self,
        folder: &str,
        path: Option<&str>,
        stamp: Option<&str>,
    ) -> Option<Option<&str>> {
        if let Some(id) = path.and_then(|p| self.chats.get(p)) {
            return Some(Some(id));
        }
        if folder.is_empty() {
            return None;
        }
        let mut keys = self.keys.borrow_mut();
        let key = keys
            .entry(folder.to_owned())
            .or_insert_with(|| crate::agentctl::service::host::canonical_local_path_key(folder))
            .as_str();
        // A journal travels with a conversation moved to a project. A stamp alone never owns it.
        let managed = self.roots.iter().find(|root| below_bots_root(key, root));
        let mut parent = key;
        loop {
            if let Some(id) = self.folders.get(parent) {
                // Conflicting provenance in a bot folder must not authorize either bot to delete the row.
                return Some(stamp.is_none_or(|stamp| stamp == id).then_some(id.as_str()));
            }
            let Some(root) = managed else {
                break;
            };
            let separator = if root.contains('\\') && !root.starts_with('/') {
                '\\'
            } else {
                '/'
            };
            let Some((next, _)) = parent.rsplit_once(separator) else {
                break;
            };
            if next.len() <= root.len() {
                break;
            }
            parent = next;
        }
        (managed.is_some() || self.roots.iter().any(|root| key == root)).then_some(None)
    }
}

type HomeGate = std::sync::Arc<tokio::sync::Mutex<()>>;

/// The original private schedule ids must survive a registry save during session restore.
pub(crate) fn legacy_schedule_ids(rows: &[serde_json::Value]) -> impl Iterator<Item = &str> {
    rows.iter().flat_map(|bot| {
        ["lookAround", "look_around", "tidy"]
            .into_iter()
            .filter_map(|key| bot[key].as_str())
            .filter(|id| !id.is_empty())
    })
}

pub struct Bots {
    /// The owning host checks retired folders once per launch, even with no registered bots.
    pub(in crate::agentctl) folders_checked: bool,
    dirty: bool,
    /// A damaged or unreadable registry can look exactly like one with no bots.
    complete: bool,
    #[cfg(test)]
    pub(in crate::agentctl) fail_writes: bool,
    legacy_schedule_ids: Vec<String>,
    home_gates: std::collections::HashMap<String, HomeGate>,
    file: Option<PathBuf>,
    bots: Vec<BotRecord>,
    fenced: Vec<BotRecord>,
}

impl Bots {
    /// Loads `file` (None: memory only); a record without an id, a name or a folder is left out.
    pub fn new(file: Option<PathBuf>) -> Bots {
        let rows = file.as_deref().and_then(|path| {
            let meta = std::fs::symlink_metadata(path).ok()?;
            if !meta.is_file() || crate::fs::disk::linked(&meta) {
                return None;
            }
            serde_json::from_slice::<Vec<serde_json::Value>>(&std::fs::read(path).ok()?).ok()
        });
        let complete = rows.is_some()
            || file.as_ref().is_none_or(|path| {
                std::fs::symlink_metadata(path)
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            });
        let rows = rows.unwrap_or_default();
        let count = rows.len();
        let legacy_schedule_ids = legacy_schedule_ids(&rows).map(str::to_owned).collect();
        let bots: Vec<_> = rows
            .into_iter()
            .filter_map(|item| serde_json::from_value::<BotRecord>(item).ok())
            .filter(|bot| !bot.id.is_empty() && !bot.name.is_empty() && !bot.folder.is_empty())
            .map(|mut bot| {
                // Older builds could save the provisional id again after Home was promoted.
                // An independent empty chat also has a provisional id. Only merge a proven alias.
                if let Some(profile) = file.as_deref().and_then(Path::parent)
                    && let Some(home) = bot.home_handle.as_ref()
                    && bot.home.as_ref() == Some(&home.native_id)
                    && bot
                        .sessions
                        .iter()
                        .any(|id| crate::agent::journal::is_pending_native_id(id))
                    && let Some(old) =
                        crate::sessions::previous_pending_id(profile, &bot.folder, home)
                    && bot.sessions.contains(&old)
                {
                    let current = home.native_id.clone();
                    bot.continue_session(&old, &current);
                }
                bot
            })
            .collect();
        let mut ids = HashSet::new();
        let unique = bots.iter().all(|bot| ids.insert(&bot.id));
        let mut registry = Bots {
            fenced: Vec::new(),
            folders_checked: false,
            dirty: false,
            complete: complete && bots.len() == count && unique,
            #[cfg(test)]
            fail_writes: false,
            file,
            bots,
            legacy_schedule_ids,
            home_gates: Default::default(),
        };
        registry.refresh_ownership();
        registry
    }

    /// Only the scheduler gets this launch snapshot. It is never saved with the bot.
    pub fn legacy_schedule_ids(&self) -> &[String] {
        &self.legacy_schedule_ids
    }

    pub fn home_gate(&mut self, id: &str) -> Option<HomeGate> {
        self.bots
            .iter()
            .find(|bot| bot.id == id && bot.moving.is_none())?;
        Some(self.home_gates.entry(id.to_owned()).or_default().clone())
    }

    /// The profile owning this bot registry and its account selections.
    pub fn profile(&self) -> Option<&Path> {
        self.file.as_deref()?.parent()
    }

    pub fn all(&self) -> &[BotRecord] {
        &self.bots
    }

    /// Every bot whose links a deletion must respect, also one being moved away. None: the registry was not read whole.
    pub fn linked(&self) -> Option<impl Iterator<Item = &BotRecord>> {
        self.complete.then(|| self.bots.iter().chain(&self.fenced))
    }

    pub fn can_reconcile(&self) -> bool {
        self.complete
            && self.fenced.is_empty()
            && !self.dirty
            && self.file.as_ref().is_none_or(|file| {
                file.symlink_metadata()
                    .is_ok_and(|m| m.is_file() && !crate::fs::disk::linked(&m))
            })
    }

    /// The bot `key` names: its id, else its name in any case.
    pub fn find(&self, key: &str) -> Option<&BotRecord> {
        self.find_index(key).map(|i| &self.bots[i])
    }

    fn find_index(&self, key: &str) -> Option<usize> {
        let key = key.trim();
        self.bots.iter().position(|bot| bot.id == key).or_else(|| {
            let name = crate::paths::nfc(key).to_lowercase();
            self.bots
                .iter()
                .position(|bot| crate::paths::nfc(&bot.name).to_lowercase() == name)
        })
    }

    /// Resolve the name and, for the first eligible paired bot, persist its notice in the same lock.
    pub fn message_target(
        &mut self,
        key: &str,
        requester: Option<&str>,
    ) -> Result<Option<(&BotRecord, bool)>, String> {
        let Some(i) = self.find_index(key) else {
            return Ok(None);
        };
        let bot = &mut self.bots[i];
        if let Some(requester) = requester
            && bot.undecided_reach()
            && !bot.paused
            && bot.legacy_peer_request.is_none()
        {
            bot.legacy_peer_request = Some(requester.to_owned());
            if let Err(error) = self.save_checked() {
                self.bots[i].legacy_peer_request = None;
                self.save();
                return Err(error);
            }
            return Ok(Some((&self.bots[i], true)));
        }
        Ok(Some((&self.bots[i], false)))
    }

    /// The bot whose chats run in `cwd`.
    pub fn of_folder(&self, cwd: &str) -> Option<&BotRecord> {
        self.bots.iter().find(|bot| same_bot_cwd(&bot.folder, cwd))
    }

    /// The bot `session` is a chat of.
    pub fn of_session(&self, session: &str) -> Option<&BotRecord> {
        self.bots.iter().find(|bot| bot.has_session(session))
    }

    fn push(&mut self, mut bot: BotRecord) {
        bot.model = bot
            .model
            .as_deref()
            .and_then(crate::agent::concrete_model)
            .map(str::to_owned);
        self.bots.push(bot);
    }

    pub fn add(&mut self, bot: BotRecord) {
        if !self.ownership_blocked(&bot.id) {
            self.push(bot);
            self.save();
        }
    }

    /// Never acknowledge a new folder until its record is saved. Paired
    /// creation also requires a durable receipt, even on an in-memory host.
    pub fn add_checked(&mut self, bot: BotRecord) -> Result<(), String> {
        if self.ownership_blocked(&bot.id) {
            return Err("Bot ownership is pending.".into());
        }
        let paired = bot.creation_receipt.is_some();
        self.push(bot);
        let saved = if paired {
            self.save_peer()
        } else {
            self.save_checked()
        };
        if let Err(error) = saved {
            self.bots.pop();
            // Supersede a deferred disk-full write with the accepted state.
            self.save();
            return Err(error);
        }
        self.dirty = false;
        Ok(())
    }

    /// Changes the bot `id` and saves; its record as it is now.
    pub fn change(&mut self, id: &str, change: impl FnOnce(&mut BotRecord)) -> Option<BotRecord> {
        let bot = self.bots.iter_mut().find(|bot| bot.id == id)?;
        bot.apply_change(change);
        let changed = bot.clone();
        self.save();
        Some(changed)
    }

    /// A directory operation can proceed only after its intent has actually reached disk.
    /// Supersede a disk-full retry containing the rejected change with the original state.
    pub fn change_checked(
        &mut self,
        id: &str,
        change: impl FnOnce(&mut BotRecord),
    ) -> Result<BotRecord, String> {
        let i = self
            .bots
            .iter()
            .position(|bot| bot.id == id)
            .ok_or("That bot is gone.")?;
        let before = self.bots[i].clone();
        self.bots[i].apply_change(change);
        if let Err(error) = self.save_checked() {
            self.bots[i] = before;
            self.save();
            return Err(error);
        }
        self.dirty = false;
        Ok(self.bots[i].clone())
    }

    /// The model `model` of `backend`, with `rest`, as the owner picked it for a whole group: also over an earlier pick
    /// that differs by the model alone. Each of its chats for groups owes it from now on.
    pub fn pick_group_model(
        &mut self,
        id: &str,
        backend: crate::agent::BackendId,
        model: Option<String>,
        rest: GroupModel,
    ) -> Option<BotRecord> {
        let bot = self.bots.iter_mut().find(|bot| bot.id == id)?;
        bot.model = model;
        bot.backend = Some(backend);
        bot.group_model = Some(rest);
        bot.model_due = bot
            .room_chats
            .iter()
            .chain(&bot.home)
            .filter(|chat| !bot.superseded_sessions.contains_key(*chat))
            .cloned()
            .collect();
        let changed = bot.clone();
        self.save();
        Some(changed)
    }

    pub fn change_reach(
        &mut self,
        id: &str,
        reach: Vec<String>,
        owner: bool,
        change: impl FnOnce(&mut BotRecord),
    ) -> Result<Option<BotRecord>, String> {
        let Some(i) = self.bots.iter().position(|bot| bot.id == id) else {
            return Ok(None);
        };
        let bot = &mut self.bots[i];
        if !owner && bot.undecided_reach() {
            return Err("Only the owner on this computer can set this bot's legacy access.".into());
        }
        let before = bot.clone();
        bot.apply_change(change);
        bot.all_paired = Some(false);
        bot.reach = reach;
        bot.legacy_peer_request = None;
        if let Err(error) = self.save_checked() {
            self.bots[i] = before;
            self.save();
            return Err(error);
        }
        Ok(Some(self.bots[i].clone()))
    }

    pub fn remove(&mut self, id: &str) -> Result<Option<BotRecord>, String> {
        let Some(at) = self.bots.iter().position(|bot| bot.id == id) else {
            return Ok(None);
        };
        let removed = self.bots.remove(at);
        if let Err(err) = self.save_checked() {
            self.bots.insert(at, removed);
            self.save();
            return Err(err);
        }
        self.home_gates.remove(id);
        Ok(Some(removed))
    }

    pub fn pin_chat(&mut self, id: &str, path: &str, stock_id: &str) -> Result<(), String> {
        let at = self
            .bots
            .iter()
            .position(|bot| bot.id == id)
            .ok_or("Bot not found.")?;
        self.bots[at].chat_pins.push(ChatPin {
            path: path.into(),
            id: stock_id.into(),
        });
        if let Err(error) = self.save_checked() {
            self.bots[at].chat_pins.pop();
            // Supersede any deferred disk-full write that included the refused pin.
            self.save();
            return Err(error);
        }
        Ok(())
    }

    /// A chat of the bot whose folder is `cwd` was seen with its session file: it joins `sessions`, and the first one
    /// becomes the home chat (set once). Whether anything changed.
    pub fn observe(&mut self, cwd: &str, session: &str) -> bool {
        self.observe_chat(cwd, session, false)
    }

    pub(crate) fn observe_chat(&mut self, cwd: &str, session: &str, active: bool) -> bool {
        let Some(bot) = self
            .bots
            .iter_mut()
            .find(|bot| same_bot_cwd(&bot.folder, cwd))
        else {
            return false;
        };
        // Snapshots can lag both the registry switch and the first write of its target.
        if bot.moving.is_some() || (!active && bot.superseded_sessions.contains_key(session)) {
            return false;
        }
        let mut changed = bot.superseded_sessions.remove(session).is_some();
        if !bot.sessions.iter().any(|known| known == session) {
            bot.sessions.push(session.to_owned());
            changed = true;
        }
        if bot.home.is_none()
            && bot.peer_create.is_none()
            && !bot.is_room_chat(session)
            && !bot.room_chat_unnamed()
        {
            bot.home = Some(session.to_owned());
            changed = true;
        }
        if changed {
            self.save();
        }
        changed
    }

    /// Drops deleted session paths and pins from every bot record. When a bot's home chat was
    /// deleted, promotes the first surviving pinned or known chat that is no group's room chat, or
    /// clears `home` so the next open starts a fresh chat instead of failing on a deleted path.
    pub fn forget_sessions(&mut self, deleted: impl FnMut(&str, Option<&str>) -> bool) -> bool {
        self.forget_sessions_in(None, deleted)
    }

    pub(crate) fn forget_sessions_in(
        &mut self,
        state: Option<&HostState>,
        mut deleted: impl FnMut(&str, Option<&str>) -> bool,
    ) -> bool {
        use crate::agentctl::service::host::canonical_local_path_key;
        let profile = self.file.as_deref().and_then(Path::parent);
        let mut changed = false;
        for bot in &mut self.bots {
            let mut pruned_keys: HashSet<String> = HashSet::new();
            let pins_before = bot.chat_pins.len();
            bot.chat_pins.retain(|pin| {
                let gone = deleted(&pin.path, Some(&pin.id));
                if gone {
                    pruned_keys.insert(canonical_local_path_key(&pin.path));
                }
                !gone
            });
            changed |= bot.chat_pins.len() != pins_before;

            let mut gone = |path: &str| {
                (!pruned_keys.is_empty() && pruned_keys.contains(&canonical_local_path_key(path)))
                    || deleted(path, None)
            };
            let sessions_before = bot.sessions.len();
            bot.sessions.retain(|path| !gone(path));
            changed |= bot.sessions.len() != sessions_before;

            let workers_before = bot.workers.len();
            bot.workers
                .retain(|worker| worker.device.is_some() || !gone(&worker.session));
            changed |= bot.workers.len() != workers_before;

            if bot.home.as_deref().is_some_and(&mut gone) {
                bot.home_handle = None;
                bot.home = bot
                    .chat_pins
                    .iter()
                    .find(|pin| {
                        !bot.is_room_chat(&pin.path) && !bot.superseded(&pin.path, profile, state)
                    })
                    .map(|pin| pin.path.clone())
                    .or_else(|| {
                        let mut chats = bot.sessions.iter();
                        chats.find(|chat| !bot.is_room_chat(chat)).cloned()
                    });
                changed = true;
            }
            let rooms_before = bot.room_chats.len();
            bot.room_chats.retain(|path| !gone(path));
            changed |= bot.room_chats.len() != rooms_before;
            // Neither endpoint owns the other file. A reused Home is independent.
            let before = bot.superseded_sessions.len();
            bot.superseded_sessions.retain(|old, current| {
                bot.home.as_ref() != Some(old) && !gone(old) && !gone(current)
            });
            changed |= before != bot.superseded_sessions.len();
        }
        if changed {
            self.save();
        }
        changed
    }

    /// `owner` identifies an explicit spawn or hand. A passive observation names only an opener.
    pub fn observe_worker(&mut self, owner: Option<&str>, tab_id: &str, seen: BotWorker) -> bool {
        let changed = self.update_worker(owner, tab_id, seen);
        if changed {
            self.save();
        }
        changed
    }

    /// Drop any former bot's authority durably before changing the opener, even on a retry of a failed write.
    pub fn hand_worker(&mut self, id: &str, tab_id: &str, seen: BotWorker) -> Result<bool, String> {
        let changed = self.update_worker(Some(id), tab_id, seen);
        self.save_checked()?;
        Ok(changed)
    }

    fn update_worker(&mut self, owner: Option<&str>, tab_id: &str, seen: BotWorker) -> bool {
        let Some(owner) = self.bots.iter().position(|bot| match owner {
            Some(id) => bot.id == id,
            None => seen
                .opened_by_session
                .as_deref()
                .is_some_and(|file| bot.has_session(file)),
        }) else {
            return false;
        };
        let same = |known: &BotWorker| {
            known.device == seen.device
                && (known.session == seen.session || known.session == tab_id)
        };
        // A stale parent snapshot must never transfer a worker away from its recorded bot.
        if seen.origin.is_none()
            && self
                .bots
                .iter()
                .enumerate()
                .any(|(i, bot)| i != owner && bot.workers.iter().any(&same))
        {
            return false;
        }
        let mut removed = false;
        for (index, other) in self.bots.iter_mut().enumerate() {
            if index == owner {
                continue;
            }
            let before = other.workers.len();
            other.workers.retain(|known| !same(known));
            removed |= before != other.workers.len();
        }
        let bot = &mut self.bots[owner];
        if seen.device.is_none()
            && same_bot_cwd(&seen.cwd, &bot.folder)
            && bot.has_session(&seen.session)
        {
            return removed;
        }
        let at = bot.workers.iter().position(same);
        // Only the opening operation may turn its pending tab into a deletion authority for a file.
        if seen.origin.is_none()
            && at.is_some_and(|at| {
                let known = &bot.workers[at];
                known.origin == Some(WorkerOrigin::Opened)
                    && known.session == tab_id
                    && seen.session != tab_id
            })
        {
            return false;
        }
        let worker = match at {
            Some(at) => BotWorker {
                origin: seen.origin.or_else(|| {
                    if bot.workers[at].session == seen.session {
                        bot.workers[at].origin
                    } else {
                        Some(WorkerOrigin::Observed)
                    }
                }),
                since: bot.workers[at].since.clone(),
                title: if seen.title.is_empty() {
                    bot.workers[at].title.clone()
                } else {
                    seen.title
                },
                ..seen
            },
            // Keep None only on records written before origin was introduced.
            None => BotWorker {
                origin: seen.origin.or(Some(WorkerOrigin::Observed)),
                ..seen
            },
        };
        if at.is_some_and(|at| bot.workers[at] == worker) {
            return removed;
        }
        match at {
            Some(at) => bot.workers[at] = worker,
            None => bot.workers.push(worker),
        }
        true
    }

    /// Session files of every paused bot's chats.
    pub fn paused_sessions(&self) -> Vec<String> {
        self.bots
            .iter()
            .filter(|bot| bot.paused)
            .flat_map(|bot| bot.home.iter().chain(bot.sessions.iter()).cloned())
            .collect()
    }

    /// A stale selection must not replace an explicit reach decision made after the dialog opened.
    pub fn decide_legacy_peers(
        &mut self,
        ids: &HashSet<&str>,
        allow: bool,
    ) -> Result<bool, String> {
        if ids.is_empty()
            || self
                .bots
                .iter()
                .filter(|bot| ids.contains(bot.id.as_str()) && !bot.paused && bot.undecided_reach())
                .count()
                != ids.len()
        {
            return Ok(false);
        }
        let mut previous = Vec::with_capacity(ids.len());
        for (index, bot) in self.bots.iter_mut().enumerate() {
            if ids.contains(bot.id.as_str()) {
                previous.push((index, bot.legacy_peer_request.take()));
                bot.all_paired = Some(allow);
            }
        }
        if let Err(error) = self.save_checked() {
            for (index, request) in previous {
                self.bots[index].all_paired = None;
                self.bots[index].legacy_peer_request = request;
            }
            self.save();
            return Err(error);
        }
        Ok(true)
    }

    /// The existing bot pass retries the latest snapshot, never individual moves.
    pub(crate) fn retry_save(&mut self) {
        if self.dirty {
            self.save();
        }
    }

    fn save(&mut self) {
        let saved = self.save_checked();
        self.dirty = saved.is_err();
        if let Err(error) = saved {
            eprintln!("[bots] not saved: {error}");
        }
    }

    fn save_checked(&self) -> Result<(), String> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        if !self.complete
            || file
                .symlink_metadata()
                .is_ok_and(|m| crate::fs::disk::linked(&m))
        {
            return Err("Cannot replace an incomplete or linked bot registry.".into());
        }
        #[cfg(test)]
        if self.fail_writes {
            return Err("injected bot registry write failure".into());
        }
        let text = serde_json::to_string(&self.bots.iter().chain(&self.fenced).collect::<Vec<_>>())
            .map_err(|error| error.to_string())?;
        write_text(file, &text, Some(0o600))
    }
}

fn name_component(name: &str, max_bytes: usize) -> String {
    let mut slug = String::new();
    for c in name.chars() {
        if slug.len() + c.len_utf8() > max_bytes {
            break;
        }
        if c.is_alphanumeric() {
            slug.push(c);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        return "bot".to_owned();
    }
    slug
}

/// Recognize the lowercased, unbounded names used before portable folder names.
/// This spelling is only for comparison, never to construct a path.
pub(in crate::agentctl) fn legacy_slug(name: &str) -> String {
    crate::paths::nfc(&name_component(&name.trim().to_lowercase(), usize::MAX))
}

/// A folder name for `name`: its letters and digits in NFC, every other run one `-`.
pub fn slug(name: &str) -> String {
    // Leave room in a 255-byte component for a numeric collision suffix.
    let mut slug = name_component(&crate::paths::nfc(name.trim()), 240);
    // Win32 device names are reserved with any casing, even before an extension.
    let folded = slug.to_ascii_lowercase();
    if matches!(folded.as_str(), "con" | "prn" | "aux" | "nul")
        || ["com", "lpt"].iter().any(|prefix| {
            folded.strip_prefix(prefix).is_some_and(|n| {
                matches!(
                    n,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
        })
    {
        slug.push_str("-bot");
    }
    slug
}

/// The first paragraph of `<folder>/SOUL.md` that is not a heading, white space collapsed, cut to `SPECIALTY_CHARS`.
pub fn specialty(folder: &Path) -> Option<String> {
    specialty_of(&std::fs::read_to_string(folder.join("SOUL.md")).ok()?)
}

/// `specialty` of a `SOUL.md` text: a heading line ends a paragraph and is never part of one.
pub fn specialty_of(text: &str) -> Option<String> {
    let mut words: Vec<&str> = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            if !words.is_empty() {
                break;
            }
            continue;
        }
        words.extend(line.split_whitespace());
    }
    if words.is_empty() {
        return None;
    }
    let collapsed = words.join(" ");
    let mut cut: String = collapsed.chars().take(SPECIALTY_CHARS).collect();
    if cut.chars().count() < collapsed.chars().count() {
        cut.pop();
        cut.push('…');
    }
    Some(cut)
}

#[cfg(test)]
mod host_mcp_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_record_from_before_the_setting_allows_every_host_server() {
        let legacy: BotRecord =
            serde_json::from_str(r#"{"id":"bot-1","name":"Helper","folder":"/b"}"#).unwrap();
        assert_eq!(legacy.host_mcp, None);
        assert!(legacy.host_mcp_allows("github"));
        assert!(
            serde_json::to_value(&legacy)
                .unwrap()
                .get("hostMcp")
                .is_none()
        );
    }

    #[test]
    fn a_home_chat_is_known_by_every_id_it_goes_by() {
        let backend = crate::agent::BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex);
        let mut bot = BotRecord {
            home: Some("momo-journal:codex:1f".into()),
            home_handle: Some(crate::agent::ResumeHandle::new(backend, "thread-a")),
            sessions: vec!["thread-b".into()],
            ..Default::default()
        };
        bot.superseded_sessions
            .insert("momo-pending-1".into(), "thread-a".into());
        for id in ["momo-journal:codex:1f", "thread-a", "momo-pending-1"] {
            assert!(bot.is_home(id), "{id}");
        }
        assert!(!bot.is_home("thread-b"));
        bot.home = None;
        assert!(!bot.is_home("thread-a"));
    }

    #[test]
    fn a_groups_room_chat_is_never_the_home_by_itself() {
        let bot = |room_chats: &[&str]| {
            let mut bots = Bots::new(None);
            bots.bots.push(BotRecord {
                id: "bot-1".into(),
                folder: "/b".into(),
                sessions: room_chats.iter().map(|chat| (*chat).to_owned()).collect(),
                room_chats: room_chats.iter().map(|chat| (*chat).to_owned()).collect(),
                ..BotRecord::default()
            });
            bots
        };
        // Seen by its file, and under the id its provider gave it later.
        let mut bots = bot(&["/s/room.jsonl"]);
        bots.observe("/b", "/s/room.jsonl");
        assert_eq!(bots.bots[0].home, None);
        let pending = format!("{}1", crate::agent::journal::PENDING_NATIVE_PREFIX);
        let mut bots = bot(&[&pending]);
        bots.observe("/b", "real-id");
        assert_eq!(bots.bots[0].home, None, "it may be the room's");
        bots.bots[0].continue_session(&pending, "real-id");
        assert!(bots.bots[0].is_room_chat("real-id"));
        bots.observe("/b", "real-id");
        assert_eq!(bots.bots[0].home, None);
        // Any other chat is the home, and once that is deleted the next that is no room's.
        bots.observe("/b", "/s/one.jsonl");
        bots.observe("/b", "/s/two.jsonl");
        assert_eq!(bots.bots[0].home.as_deref(), Some("/s/one.jsonl"));
        bots.forget_sessions(|path, _| path == "/s/one.jsonl");
        assert_eq!(bots.bots[0].home.as_deref(), Some("/s/two.jsonl"));
        bots.forget_sessions(|path, _| path == "/s/two.jsonl");
        assert_eq!(bots.bots[0].home, None);
        assert!(bots.bots[0].has_session("real-id"));
        // Deleted itself, nothing of it is kept.
        bots.forget_sessions(|path, _| path == "real-id");
        assert!(!bots.bots[0].is_room_chat("real-id"));
    }

    #[test]
    fn a_list_allows_only_its_names_exactly_and_an_empty_one_none() {
        let mut bot = BotRecord {
            host_mcp: Some(vec!["github".into()]),
            ..BotRecord::default()
        };
        assert!(bot.host_mcp_allows("github"));
        assert!(!bot.host_mcp_allows("GitHub"));
        assert!(!bot.host_mcp_allows("linear"));
        bot.host_mcp = Some(Vec::new());
        assert!(!bot.host_mcp_allows("github"));
        let encoded = serde_json::to_string(&bot).unwrap();
        let decoded: BotRecord = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded.host_mcp, Some(Vec::new()));
    }

    #[test]
    fn the_owners_list_is_trimmed_deduplicated_and_bounded() {
        assert_eq!(host_mcp_of(&json!(null)), Ok(None));
        assert_eq!(
            host_mcp_of(&json!([" github ", "linear", "github"])),
            Ok(Some(vec!["github".into(), "linear".into()]))
        );
        assert!(host_mcp_of(&json!("github")).is_err());
        assert!(host_mcp_of(&json!([""])).is_err());
        assert!(host_mcp_of(&json!([1])).is_err());
        assert!(host_mcp_of(&json!(["../x"])).is_err());
        assert!(host_mcp_of(&json!(["a\\b"])).is_err());
        assert!(host_mcp_of(&json!(["a\nb"])).is_err());
        assert!(host_mcp_of(&json!(["x".repeat(HOST_MCP_NAME_MAX + 1)])).is_err());
        let many: Vec<String> = (0..=HOST_MCP_MAX).map(|n| format!("s{n}")).collect();
        assert!(host_mcp_of(&json!(many)).is_err());
    }
}

#[cfg(test)]
mod backend_tests {
    use super::*;
    use crate::accounts::{
        AccountIdentity, AccountModelRef, AccountRuntimeKind, AccountStatus, AccountStorageSummary,
        OrchestrationConfig, RegisteredAccount,
    };
    use crate::agent::{BackendId, DirectApiProvider, ProviderCliKind};

    const PLACEHOLDERS: &[&str] = &[
        "@default",
        "default",
        "Default Model",
        "기본값",
        "@DEFAULT",
        "google/@DEFAULT",
    ];

    #[test]
    fn legacy_bot_models_are_filtered_before_the_next_registry_save() {
        let profile = tempfile::tempdir().unwrap();
        let file = profile.path().join("bots.json");
        let backend = BackendId::ProviderCli(ProviderCliKind::Antigravity);
        let records: Vec<_> = PLACEHOLDERS
            .iter()
            .enumerate()
            .map(|(i, model)| {
                serde_json::json!({
                    "id":format!("bot-{i}"), "name":"Home", "folder":format!("/bot/{i}"),
                    "backend":backend, "model":model,
                })
            })
            .collect();
        std::fs::write(&file, serde_json::to_vec(&records).unwrap()).unwrap();
        let mut bots = Bots::new(Some(file.clone()));
        assert_eq!(bots.all().len(), records.len());
        assert!(bots.all().iter().all(|bot| bot.model.is_none()));
        bots.change("bot-0", |bot| bot.paused = true);
        let saved = read_array(&file);
        assert_eq!(saved.len(), records.len());
        assert!(saved.iter().all(|bot| bot["model"].is_null()));
    }

    #[test]
    fn a_default_selector_cannot_overwrite_the_bot_model() {
        let profile = tempfile::tempdir().unwrap();
        let file = profile.path().join("bots.json");
        let mut bots = Bots::new(Some(file.clone()));
        bots.add(BotRecord {
            id: "bot".into(),
            name: "Home".into(),
            folder: "/bot".into(),
            backend: Some(BackendId::ProviderCli(ProviderCliKind::Antigravity)),
            model: Some("gemini-4-neon".into()),
            ..BotRecord::default()
        });
        for &model in PLACEHOLDERS {
            let changed = bots
                .change("bot", |bot| bot.model = Some(model.into()))
                .unwrap();
            assert_eq!(changed.model.as_deref(), Some("gemini-4-neon"), "{model}");
        }
        bots.change_reach("bot", vec!["peer".into()], true, |bot| {
            bot.model = Some("Default Model".into());
        })
        .unwrap()
        .unwrap();
        let mut restored = Bots::new(Some(file));
        assert_eq!(restored.find("bot").unwrap().reach, ["peer"]);
        assert_eq!(
            restored.find("bot").unwrap().model.as_deref(),
            Some("gemini-4-neon")
        );
        restored.change("bot", |bot| bot.model = None);
        assert_eq!(restored.find("bot").unwrap().model, None);
    }

    fn account(id: &str, backend: BackendId) -> RegisteredAccount {
        RegisteredAccount {
            id: id.to_owned(),
            kind: AccountRuntimeKind::from(backend.kind()),
            backend,
            label: id.to_owned(),
            enabled: true,
            identity: AccountIdentity::default(),
            storage: AccountStorageSummary::EncryptedSecret,
            custom_base_url: None,
            catalog: Default::default(),
            cached_models: Vec::new(),
            status: AccountStatus::Ready,
            created_at_ms: 1,
            updated_at_ms: 1,
            last_verified_at_ms: Some(1),
        }
    }

    #[test]
    fn a_bot_without_its_own_backend_follows_the_account_pools_default_and_never_assumes_omp() {
        let legacy: BotRecord = serde_json::from_str(r#"{"id":"bot-1","name":"Helper"}"#)
            .expect("legacy bot JSON deserializes");
        assert_eq!(legacy.backend, None);
        let serialized = serde_json::to_value(&legacy).expect("serialize legacy bot");
        assert!(serialized.get("backend").is_none());

        let claude = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
        let accounts = vec![
            account("acc-omp", BackendId::Omp),
            account("acc-claude", claude),
        ];
        // The orchestration's default coordinator decides, not the order of the pool.
        let coordinator = OrchestrationConfig {
            default_coordinator: Some(AccountModelRef {
                account_id: "acc-claude".to_owned(),
                model_id: "claude-sonnet-4-5".to_owned(),
                sub_provider: None,
                speed: Default::default(),
                effort: None,
            }),
            ..OrchestrationConfig::default()
        };
        assert_eq!(
            legacy.effective_backend(None, &accounts, Some(&coordinator)),
            Some(claude)
        );
        // The preferred default backend when no coordinator is set and an account has it.
        assert_eq!(
            legacy.effective_backend(Some(claude), &accounts, None),
            Some(claude)
        );
        // omp only when omp is what is set up.
        assert_eq!(
            legacy.effective_backend(None, &accounts[..1], None),
            Some(BackendId::Omp)
        );
        assert_eq!(
            legacy.effective_backend(Some(BackendId::Omp), &[], None),
            None
        );

        // A bot's own backend stays whatever the pool says.
        let mut custom = legacy.clone();
        custom.backend = Some(BackendId::Omp);
        assert_eq!(
            custom.effective_backend(None, &accounts, Some(&coordinator)),
            Some(BackendId::Omp)
        );
        let direct = BackendId::DirectApi(DirectApiProvider::OpenAi);
        custom.backend = Some(direct);
        assert_eq!(custom.effective_backend(None, &[], None), Some(direct));
        let encoded = serde_json::to_string(&custom).expect("serialize custom bot");
        let decoded: BotRecord = serde_json::from_str(&encoded).expect("deserialize custom bot");
        assert_eq!(decoded.backend, Some(direct));
    }
}
