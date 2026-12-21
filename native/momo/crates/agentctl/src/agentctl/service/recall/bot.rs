//! Bot conversations are private to the bot service. The generic session
//! catalog deliberately grants neither history nor resume rights for them.
use super::{
    AgentControl, ControlTab, Fail, Keywords, Matches, R, StoredSession, saved_id_of_path,
};
use crate::agent::backends::direct_api::ConversationRole;
use crate::agent::journal::JournalStore;
use crate::agentctl::runtime::{same_bot_cwd, saved_bot_chat};
use crate::sessions;
use std::collections::HashSet;
use std::path::Path;

impl AgentControl {
    // Use this same admission on PTC replay. A folder or title alone never authorizes a read.
    pub(in crate::agentctl::service) async fn recall_bot_rows(
        &self,
        caller: &ControlTab,
    ) -> R<Vec<StoredSession>> {
        if caller.device.is_some() || caller.hidden || caller.viewing || caller.agent_worker {
            return Ok(vec![]);
        }
        let Some(session) = caller.session_path.as_deref() else {
            return Ok(vec![]);
        };
        let Some(bot) = self
            .bots()
            .of_session(session)
            .filter(|bot| {
                !bot.paused
                    && bot.moving.is_none()
                    && caller.bot_chat_id.as_ref().is_none_or(|id| id == &bot.id)
                    && same_bot_cwd(&bot.folder, &caller.cwd)
                    && !bot.superseded_sessions.contains_key(session)
            })
            .cloned()
        else {
            return Ok(vec![]);
        };
        if self.worker_revoked(caller)
            || self.native_worker(caller)
            || self.host.state().deleted_at_path(session, None).is_some()
        {
            return Ok(vec![]);
        }
        let ctl = self.clone();
        tokio::task::spawn_blocking(move || {
            let state = ctl.host.state();
            let hidden = state
                .prefs_file
                .as_deref()
                .map(sessions::ipc::peer::hidden_paths)
                .transpose()
                .map_err(|e| Fail::other(e.message))?
                .unwrap_or_default();
            let profile = ctl.bots().profile().map(Path::to_owned);
            let mut rows = Vec::new();
            let mut seen = HashSet::new();
            for session in bot.home.iter().chain(&bot.sessions) {
                if !seen.insert(session)
                    || bot.superseded_sessions.contains_key(session)
                    || hidden.contains(session)
                    || state.deleted_at_path(session, None).is_some()
                    || state.tabs.iter().any(|t| {
                        t.device.is_none() && t.hidden && t.session_path.as_ref() == Some(session)
                    })
                    || ctl
                        .bots()
                        .all()
                        .iter()
                        .any(|other| other.id != bot.id && other.has_session(session))
                {
                    continue;
                }
                let mut row = StoredSession {
                    cwd: bot.folder.clone(),
                    bot_chat_id: Some(bot.id.clone()),
                    title: if bot.home.as_ref() == Some(session) {
                        super::super::work::home_chat_title(&bot.name)
                    } else {
                        bot.name.clone()
                    },
                    ..Default::default()
                };
                let modified = if Path::new(session).is_absolute() {
                    if !saved_bot_chat(&ctl.bots(), &state, &bot, session) {
                        continue;
                    }
                    let Some(id) = saved_id_of_path(Some(session)) else {
                        continue;
                    };
                    row.id = id;
                    row.path = session.clone();
                    let Some(at) = std::fs::metadata(session)
                        .ok()
                        .and_then(|m| m.modified().ok())
                        .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
                    else {
                        continue;
                    };
                    at.as_millis() as u64
                } else {
                    let Some(profile) = profile.as_deref() else {
                        continue;
                    };
                    let Ok(handle) = ctl.saved_native_bot_handle(&bot.id, session) else {
                        continue;
                    };
                    let Some(id) = handle.journal_id() else {
                        continue;
                    };
                    row.path = sessions::journal_ref(handle.backend, &id);
                    row.id = row.path.clone();
                    let store = JournalStore::new(profile.join("agent-journals"));
                    let Ok(Some((header, modified))) = store.catalog_header(&id) else {
                        continue;
                    };
                    if !sessions::bot_chat_header_matches(
                        &header,
                        handle.backend,
                        &handle.native_id,
                        &bot.folder,
                    ) || handle.is_worker()
                        || sessions::deleted::has(&row.path, None)
                        || sessions::agent_journal_hidden(profile, &hidden, &handle)
                    {
                        continue;
                    }
                    row.native_handle = Some(handle);
                    modified
                };
                if state.deleted_at_id(&row.id).is_some()
                    || state.deleted_at_path(&row.path, None).is_some()
                {
                    continue;
                }
                row.modified = crate::schedules::rules::iso(modified as i64);
                rows.push(row);
            }
            Ok(rows)
        })
        .await
        .map_err(|_| Fail::other("Bot history unavailable"))?
    }
}

impl Matches {
    pub(super) fn search_bot(
        &mut self,
        query: &Keywords,
        row: &StoredSession,
        profile: &Path,
        limit: usize,
    ) -> Option<()> {
        let handle = row.native_handle.as_ref()?;
        let store = JournalStore::new(profile.join("agent-journals"));
        let snapshot = store.catalog_history(&handle.journal_id()?).ok()?;
        if snapshot.backend != Some(handle.backend)
            || !same_bot_cwd(snapshot.cwd.as_deref()?.to_str()?, &row.cwd)
            || snapshot
                .metadata
                .get("catalogNativeId")
                .is_some_and(|id| id != &handle.native_id)
        {
            return None;
        }
        self.search(
            query,
            row,
            snapshot.messages.into_iter().filter_map(|m| match m.role {
                ConversationRole::User => Some((true, m.content)),
                ConversationRole::Assistant => Some((false, m.content)),
                ConversationRole::Tool => None,
            }),
            limit,
        );
        Some(())
    }
}
