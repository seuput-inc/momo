//! Where a bot's worker reports when main names no open tab as its opener. Tab ids change at every relaunch, and a
//! bot's agy Home goes on in a new conversation once its pictures fill the old one, so the saved opener a restored
//! worker carries can name a session no tab holds any more. The bot's own records do not lose it: the worker link
//! (`BotWorker.opened_by_session`, moved along with a continued conversation by `continue_session`), the item's open
//! (`ItemWork.requested_by`, moved by `promote_local_session`) and the bot's current Home. Without them a worker
//! restored after such a move had no opener: its `momo_report` was refused ("nobody opened this one"), its finished
//! turn sent no done mail and woke nobody, and `momo_sessions {mine}` in the bot's chat left it out.

use std::collections::HashMap;

use super::super::AgentControl;
use super::super::host::HostState;
use super::super::types::ControlTab;

/// A bot worker's opener as the bot's records place it.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::agentctl::service) struct WorkerOpener {
    /// The bot's name: `bot:<name>` reaches its Home, waking or reopening it.
    pub bot: String,
    /// The open tab of this computer holding the first of the worker's openers that one holds, in order: the chat the
    /// bot's worker link names, the chat its item's open came from, the bot's Home.
    pub tab: Option<String>,
}

/// Whether main names a live opener for `tab`: a tab of this app or an outside caller. A saved opener no tab holds,
/// or a tab id from before a relaunch, names none.
pub(in crate::agentctl::service) fn has_live_opener(state: &HostState, tab: &str) -> bool {
    state.parent_of(tab).is_some_and(|parent| {
        state.outside_callers.contains_key(parent)
            || state.tabs.iter().any(|open| open.tab_id == parent)
    })
}

/// The open tab of this computer holding `session`, other than `tab` itself.
fn holder<'a>(state: &'a HostState, tab: &ControlTab, session: &str) -> Option<&'a ControlTab> {
    state.tabs.iter().find(|open| {
        open.device.as_deref().is_none_or(str::is_empty)
            && !open.viewing
            && open.tab_id != tab.tab_id
            && open.session_path.as_deref() == Some(session)
    })
}

impl AgentControl {
    /// `tab`'s opener as its bot's records place it, when main names no live one (`has_live_opener`): None for a tab
    /// that has one, a paired or viewed tab, one with no saved session, or a session no bot's record links.
    pub(in crate::agentctl::service) fn worker_opener(
        &self,
        state: &HostState,
        tab: &ControlTab,
    ) -> Option<WorkerOpener> {
        if tab
            .device
            .as_deref()
            .is_some_and(|device| !device.is_empty())
            || tab.viewing
            || has_live_opener(state, &tab.tab_id)
        {
            return None;
        }
        let path = tab
            .session_path
            .as_deref()
            .filter(|path| !path.is_empty())?;
        let names_it = |session: &str| {
            session == path
                || session == tab.tab_id
                || tab.former_ids.iter().any(|id| id == session)
        };
        // One registry at a time: neither lock is ever held while the other is taken.
        let linked = self.bots().all().iter().find_map(|bot| {
            bot.workers
                .iter()
                .find(|worker| worker.device.is_none() && names_it(&worker.session))
                .map(|worker| (bot.id.clone(), worker.opened_by_session.clone()))
        });
        let item = {
            let items = self.items();
            items
                .bound_worker(Some(&tab.tab_id), Some(path))
                .and_then(|(id, _)| items.get(id))
                .and_then(|item| {
                    let work = item.work.as_ref()?;
                    Some((item.bot.clone(), work.requested_by.clone()))
                })
        };
        let bot_id = linked
            .as_ref()
            .map(|(bot, _)| bot)
            .or(item.as_ref().map(|(bot, _)| bot))?
            .clone();
        let (name, home) = {
            let bots = self.bots();
            let bot = bots.find(&bot_id)?;
            (bot.name.clone(), bot.home.clone())
        };
        let tab_id = [
            linked.and_then(|(_, opener)| opener),
            item.map(|(_, requested_by)| requested_by),
            home,
        ]
        .into_iter()
        .flatten()
        .filter(|session| !session.is_empty() && session != path)
        .find_map(|session| holder(state, tab, &session).map(|open| open.tab_id.clone()));
        Some(WorkerOpener {
            bot: name,
            tab: tab_id,
        })
    }

    /// Each local tab main names no live opener for whose bot's records place one in an open tab: tab → that tab.
    pub(crate) fn worker_openers(&self, state: &HostState) -> HashMap<String, String> {
        state
            .tabs
            .iter()
            .filter(|tab| {
                tab.device.as_deref().is_none_or(str::is_empty)
                    && !tab.viewing
                    && !tab.session_moved
                    && tab
                        .session_path
                        .as_deref()
                        .is_some_and(|path| !path.is_empty())
                    && !has_live_opener(state, &tab.tab_id)
            })
            .filter_map(|tab| {
                let opener = self.worker_opener(state, tab)?.tab?;
                Some((tab.tab_id.clone(), opener))
            })
            .collect()
    }

    /// The tabs whose bot's records place their opener in `caller_tab_id` (`worker_openers`), for `opened_by`: a bot's
    /// chat owns its workers from the moment a relaunch restores them, before the runtime binds them back. Empty at
    /// once for a chat no bot knows.
    pub(in crate::agentctl::service) fn workers_placed_with(
        &self,
        state: &HostState,
        caller_tab_id: &str,
    ) -> Vec<String> {
        let Some(path) = state
            .tabs
            .iter()
            .find(|tab| tab.tab_id == caller_tab_id)
            .and_then(|tab| tab.session_path.as_deref())
            .filter(|path| !path.is_empty())
        else {
            return Vec::new();
        };
        let known = self.bots().all().iter().any(|bot| {
            bot.has_session(path)
                || bot
                    .workers
                    .iter()
                    .any(|worker| worker.opened_by_session.as_deref() == Some(path))
        });
        if !known {
            return Vec::new();
        }
        let mut placed = self
            .worker_openers(state)
            .into_iter()
            .filter(|(_, opener)| opener == caller_tab_id)
            .map(|(tab, _)| tab)
            .collect::<Vec<_>>();
        // In the order the tabs are listed, as `opened_by` returns them.
        placed.sort_by_key(|id| state.tabs.iter().position(|tab| &tab.tab_id == id));
        placed
    }
}
