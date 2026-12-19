//! Saved segments of a single bot conversation. Only explicit handoffs join
//! sessions. The original files and the model's handoff stay unchanged.
use crate::agent::{AdapterRegistry, ResumeHandle, journal::JournalStore};
use crate::agentctl::{journal::bots::BotRecord, runtime::owned_stock_chat};
use std::path::Path;

pub(crate) fn owned_native(profile: &Path, bot: &BotRecord, path: &str) -> Option<ResumeHandle> {
    let found = super::bot_chat_journals(profile, &bot.folder, path);
    if found.foreign || found.owned.len() != 1 {
        return None;
    }
    found.owned.into_iter().next()
}

/// Delete a provisional journal only through its confirmed owner. Following
/// a pending id on its own could remove an unrelated active conversation.
pub(crate) fn prior_native_for_delete(
    profile: &Path,
    bot: &BotRecord,
    path: &str,
) -> Result<Option<ResumeHandle>, crate::server::Fault> {
    let Some(handle) = owned_native(profile, bot, path) else {
        return Ok(None);
    };
    if crate::agent::journal::is_pending_native_id(path)
        && super::catalog::promoted_native(profile, handle.backend, path)?.is_some()
    {
        return Ok(None);
    }
    Ok(Some(handle))
}

pub(crate) fn readable(bot: &BotRecord, profile: Option<&Path>, path: &str) -> bool {
    if super::deleted::has(path, None) {
        return false;
    }
    if Path::new(path).is_absolute() {
        return owned_stock_chat(bot, path)
            && !crate::agent::stock_tail::stock_session_tail(path).is_empty();
    }
    let Some(profile) = profile else { return false };
    let Some(handle) = owned_native(profile, bot, path) else {
        return false;
    };
    let Some(id) = AdapterRegistry::journal_id(handle.backend, path) else {
        return false;
    };
    JournalStore::new(profile.join("agent-journals"))
        .catalog_history(&id)
        .is_ok_and(|history| !history.messages.is_empty())
}

impl BotRecord {
    fn fallback(&self, profile: Option<&Path>, current: &str) -> Option<String> {
        if super::deleted::has(current, None) || readable(self, profile, current) {
            return None;
        }
        self.predecessors(current)
            .into_iter()
            .rev()
            .find(|old| readable(self, profile, old))
    }

    pub(crate) fn saved_fallback(&self, profile: Option<&Path>, path: &str) -> bool {
        self.superseded_sessions.get(path).is_some_and(|current| {
            self.has_session(current) && self.fallback(profile, current).as_deref() == Some(path)
        })
    }

    /// On a read snapshot only, keep the latest readable segment as the
    /// reopen target while its replacement is unwritten or header-only.
    pub(crate) fn project_saved(&mut self, profile: Option<&Path>) -> Vec<String> {
        let mut waiting = Vec::new();
        if self.superseded_sessions.is_empty() {
            return waiting;
        }
        let targets = self
            .superseded_sessions
            .values()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>();
        for current in targets {
            if self.has_session(&current)
                && let Some(old) = self.fallback(profile, &current)
            {
                self.continue_session(&current, &old);
                if self.home.as_ref() == Some(&current) {
                    self.home_handle = profile.and_then(|p| owned_native(p, self, &old));
                    self.home = Some(old);
                }
                waiting.push(current);
            }
        }
        waiting
    }
}

/// Do not grant access to, or remove, a file another bot or worker names.
/// Header verification below is independent of this registry check.
pub(crate) fn exclusive(records: &[BotRecord], bot: &BotRecord, path: &str) -> bool {
    !records.iter().any(|other| {
        other
            .workers
            .iter()
            .any(|worker| worker.device.is_none() && worker.session == path)
            || (other.id != bot.id
                && (other.has_session(path)
                    || other.superseded(path)
                    || other.chat_pins.iter().any(|pin| pin.path == path)))
    })
}

pub(crate) fn chain(
    profile: &Path,
    storage: &serde_json::Value,
    path: &str,
    cwd: Option<&str>,
) -> Option<BotRecord> {
    let records =
        serde_json::from_value::<crate::agentctl::journal::bots::BotStorage>(storage.clone())
            .ok()?
            .records()?;
    let mut candidates = records
        .iter()
        .filter(|b| b.has_session(path) || b.saved_fallback(Some(profile), path));
    let (Some(bot), None) = (candidates.next(), candidates.next()) else {
        return None;
    };
    if bot.moving.is_some()
        || bot.superseded_sessions.is_empty()
        || !exclusive(&records, bot, path)
        || cwd.is_some_and(|cwd| !crate::agentctl::runtime::same_bot_cwd(cwd, &bot.folder))
    {
        return None;
    }
    let mut view = bot.clone();
    if !bot.has_session(path) {
        view.project_saved(Some(profile));
    }
    view.superseded_sessions
        .retain(|old, target| target == path && exclusive(&records, bot, old));
    Some(view)
}
