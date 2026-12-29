//! Read only the locally registered bot conversations. A caller never supplies a
//! filename on the other computer. A conversation is a transcript, not a resume handle.
use std::path::Path;

use super::{BotRecord, Value, invalid, io};
use crate::agent::journal::{
    JournalStore, conversation_messages_to_omp_transcript_with_timestamps,
};
use crate::agentctl::runtime::{same_bot_cwd, saved_stock_identity};
use crate::agentctl::service::host::{HostState, canonical_local_path_key};
use crate::ipc::IpcContext;
use crate::sessions;
use serde_json::json;

fn visible(state: &HostState, hidden: &[String], path: &str) -> bool {
    state.deleted_at_path(path, None).is_none()
        && state.deleted_local_id(path).is_none()
        && !sessions::deleted::has(path, None)
        && !sessions::deleted::mutating(path, None)
        && !state.tabs.iter().any(|tab| {
            tab.device.is_none()
                && (tab.hidden || tab.busy || tab.resuming || !tab.asks.is_empty())
                && tab.session_path.as_deref() == Some(path)
        })
        && !hidden.iter().any(|name| {
            name == path
                || super::super::lists_conversation(name, path)
                || Path::new(path).is_absolute()
                    && canonical_local_path_key(name) == canonical_local_path_key(path)
        })
}

pub(super) fn native(
    profile: &Path,
    state: &HostState,
    hidden: &[String],
    bot: &BotRecord,
    path: &str,
) -> io::Result<Vec<Value>> {
    if !visible(state, hidden, path) {
        return Err(invalid());
    }
    let handle = if path.starts_with("momo-journal:") {
        sessions::bot_journal_resume(profile, path).ok_or_else(invalid)?
    } else {
        if !crate::schedules::rules::native_session_id(path) {
            return Err(invalid());
        }
        let mut journals = sessions::bot_chat_journals(profile, &bot.folder, path);
        if journals.foreign || journals.owned.len() != 1 {
            return Err(invalid());
        }
        journals.owned.remove(0)
    };
    let id = handle.journal_id().ok_or_else(invalid)?;
    let reference = sessions::journal_ref(handle.backend, &id);
    if handle.is_worker()
        || !visible(state, hidden, &reference)
        || !visible(state, hidden, &handle.native_id)
        || sessions::agent_journal_hidden(profile, hidden, &handle)
    {
        return Err(invalid());
    }
    let store = JournalStore::new(profile.join("agent-journals"));
    let (header, _) = store
        .catalog_header(&id)
        .map_err(|_| invalid())?
        .ok_or_else(invalid)?;
    if !sessions::bot_chat_header_matches(&header, handle.backend, &handle.native_id, &bot.folder) {
        return Err(invalid());
    }
    let saved = store.catalog_history(&id).map_err(|_| invalid())?;
    if saved.backend != Some(handle.backend)
        || saved.cwd != header.cwd
        || saved.recovered_corrupt_tail
        || saved.discarded_lines != 0
        || saved.open_turn.is_some()
    {
        return Err(invalid());
    }
    let mut messages = conversation_messages_to_omp_transcript_with_timestamps(
        saved.messages,
        &saved.message_timestamps,
    );
    for index in saved.continuation_inputs {
        let row = messages
            .get_mut(index)
            .filter(|m| m["role"] == "user")
            .ok_or_else(invalid)?;
        row["attribution"] = json!("continuation");
    }
    // Session mail lives beside message entries. Preserve its original position
    // without installing an inbox or wake-up request at the destination.
    let mut mail = Vec::new();
    for (key, record) in saved.mail {
        let at = *saved.mail_positions.get(&key).ok_or_else(invalid)?;
        if at > messages.len() {
            return Err(invalid());
        }
        mail.push((at, record.timestamp, record.message()));
    }
    mail.sort_by_key(|(at, time, _)| (*at, *time));
    for (at, _, message) in mail.into_iter().rev() {
        messages.insert(at, message);
    }
    Ok(messages)
}

pub(super) async fn stock(
    ctx: &IpcContext,
    state: &HostState,
    hidden: &[String],
    bot: &BotRecord,
    path: &str,
) -> io::Result<Vec<Value>> {
    if !visible(state, hidden, path) || !sessions::ipc::stock_file(path) {
        return Err(invalid());
    }
    let row = sessions::ipc::stored_folder(ctx, path)
        .await
        .map_err(|_| invalid())?;
    let id = row["id"].as_str().ok_or_else(invalid)?;
    if !visible(state, hidden, id)
        || !row["folder"]
            .as_str()
            .is_some_and(|cwd| same_bot_cwd(cwd, &bot.folder))
        || bot
            .chat_pins
            .iter()
            .any(|pin| pin.path == path && pin.id != id)
        || !saved_stock_identity(path, id, &bot.folder)
    {
        return Err(invalid());
    }
    let Some(Value::Array(messages)) =
        sessions::ipc::ipc_sessions_messages(ctx.clone(), vec![json!({"sessionPath":path})])
            .await
            .map_err(|_| invalid())?
    else {
        return Err(invalid());
    };
    if !saved_stock_identity(path, id, &bot.folder) || !visible(state, hidden, path) {
        return Err(invalid());
    }
    Ok(messages)
}

use super::{BTreeMap, BTreeSet, Items, Snapshot, selected, sessions as names};

/// Read stock through the host's existing read-only session path, before taking
/// the board lock. The service must hold its bot lifecycle gate and recompare
/// the confirmed snapshot under the transfer fence before changing ownership.
pub struct Transcripts {
    selected: BTreeMap<String, BotRecord>,
    rows: BTreeMap<String, Vec<Value>>,
    hidden: Vec<String>,
    profile: std::path::PathBuf,
}

fn hidden_paths(state: &HostState) -> io::Result<Vec<String>> {
    sessions::ipc::peer::hidden_paths(state.prefs_file.as_deref().ok_or_else(invalid)?)
        .map_err(|_| invalid())
}

impl Transcripts {
    pub async fn load(
        ctx: &IpcContext,
        state: &HostState,
        bots: &[BotRecord],
        ids: &BTreeSet<String>,
    ) -> io::Result<Self> {
        let profile = ctx.user_data.as_deref().ok_or_else(invalid)?;
        let hidden = hidden_paths(state)?;
        let mut selected_bots = BTreeMap::new();
        let mut rows = BTreeMap::new();
        for id in ids {
            let bot = selected(bots, id)?;
            for path in names(bot) {
                if !super::valid(path)
                    || bots
                        .iter()
                        .any(|other| other.id != *id && names(other).contains(path))
                {
                    return Err(invalid());
                }
                let messages = if Path::new(path).is_absolute() {
                    stock(ctx, state, &hidden, bot, path).await?
                } else {
                    native(profile, state, &hidden, bot, path)?
                };
                rows.insert(path.to_string(), messages);
            }
            selected_bots.insert(id.clone(), bot.clone());
        }
        Ok(Self {
            selected: selected_bots,
            rows,
            hidden,
            profile: profile.to_owned(),
        })
    }

    pub fn capture(
        mut self,
        store: &Items,
        bots: &[BotRecord],
        state: &HostState,
    ) -> io::Result<Snapshot> {
        if hidden_paths(state)? != self.hidden {
            return Err(invalid());
        }
        for (id, bot) in &self.selected {
            if selected(bots, id)? != bot {
                return Err(invalid());
            }
        }
        let snapshot = super::read(
            store,
            bots,
            &self.selected.keys().cloned().collect(),
            |_, path| self.rows.remove(path).ok_or_else(invalid),
        )?;
        if snapshot
            .boards
            .values()
            .flat_map(|b| b.sessions())
            .any(|path| !visible(state, &self.hidden, path))
        {
            return Err(invalid());
        }
        for board in snapshot.boards.values() {
            let workers = board
                .workers
                .iter()
                .filter(|w| w.device.is_none())
                .map(|w| w.session.as_str());
            let links = board
                .items
                .iter()
                .flat_map(|h| &h.item.links)
                .filter(|l| l.kind == "session")
                .map(|l| l.target.as_str());
            if workers
                .chain(links)
                .any(|path| !visible(state, &self.hidden, path))
            {
                return Err(invalid());
            }
        }
        for entry in &snapshot.questions {
            if let Some(path) = &entry.session
                && (!visible(state, &self.hidden, path)
                    || sessions::deleted::has_of(path, None, entry.backend)
                    || entry
                        .backend
                        .filter(|b| *b != crate::agent::BackendId::Omp)
                        .is_some_and(|backend| {
                            sessions::agent_journal_hidden(
                                &self.profile,
                                &self.hidden,
                                &crate::agent::ResumeHandle::new(backend, path),
                            )
                        }))
            {
                return Err(invalid());
            }
        }
        Ok(snapshot)
    }
}
