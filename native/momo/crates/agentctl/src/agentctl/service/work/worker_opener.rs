//! Where a bot's worker reports when main names no open tab as its opener. Tab ids change at every relaunch, and a
//! bot's agy Home goes on in a new conversation once its pictures fill the old one, so the saved opener a restored
//! worker carries can name a session no tab holds any more. The bot's own records do not lose it: the worker link
//! (`BotWorker.opened_by_session`, moved along with a continued conversation by `continue_session`), the item's open
//! (`ItemWork.requested_by`, moved by `promote_local_session`) and the bot's current Home. Without them a worker
//! restored after such a move had no opener: its `momo_report` was refused ("nobody opened this one"), its finished
//! turn sent no done mail and woke nobody, and `momo_sessions {mine}` in the bot's chat left it out.

use std::collections::HashMap;

use super::super::AgentControl;
use super::super::fail::{Fail, R};
use super::super::host::HostState;
use super::super::types::ControlTab;
use crate::agentctl::journal::bots::WorkerOrigin;
use crate::agentctl::journal::rooms::GroupOrigin;
use crate::agentctl::rules::mail::{Mail, delivery_for, mail_details, mail_text};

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

impl GroupOrigin {
    /// A stable mailbox key while the group's chat has no tab. Never passed to a host as a real tab.
    pub(in crate::agentctl::service) fn report_receiver(&self) -> String {
        format!("group-{}-{}-{}", self.room, self.created_at, self.bot)
    }
}

impl AgentControl {
    /// A worker's current assignment wins even when it carries no group. Neither an item link
    /// nor the chat that happens to be holding the worker today proves how it was started.
    pub(in crate::agentctl::service) fn worker_group(
        &self,
        tab: &ControlTab,
    ) -> Option<GroupOrigin> {
        if tab.viewing || tab.session_moved || tab.user_touched {
            return None;
        }
        let session = tab.session_path.as_deref().filter(|path| !path.is_empty());
        let name = session.unwrap_or(&tab.tab_id);
        {
            let store = self.items();
            if let Some(item) = store.session_owner(tab.device.as_deref(), name)
                && let Some(work) = &item.work
            {
                return work
                    .origin
                    .as_ref()
                    .filter(|origin| {
                        work.authorized()
                            && work.device == tab.device
                            && work.names(name)
                            && origin.bot == item.bot
                    })
                    .cloned();
            }
        }
        self.bots().all().iter().find_map(|bot| {
            bot.workers
                .iter()
                .find(|worker| {
                    worker.device == tab.device
                        && worker.session == name
                        && worker.origin == Some(WorkerOrigin::Opened)
                })?
                .group_origin
                .as_ref()
                .filter(|origin| origin.bot == bot.id)
                .cloned()
        })
    }

    /// Only a *numbered* dispatch by the current Home can supersede a previous
    /// room assignment. Fence publication before the private prompt can enter
    /// the outbox, including across a quit before the dispatch is acknowledged.
    pub(in crate::agentctl::service) fn home_dispatch(
        &self,
        caller: &ControlTab,
        target: &ControlTab,
    ) -> R<()> {
        let Some(home) = caller
            .session_path
            .as_deref()
            .filter(|_| caller.device.is_none())
        else {
            return Ok(());
        };
        let Some(origin) = self.worker_group(target) else {
            return Ok(());
        };
        let mut bots = self.bots();
        let Some(bot) = bots
            .all()
            .iter()
            .find(|bot| bot.id == origin.bot && bot.is_home(home))
        else {
            return Ok(());
        };
        let session = target.session_path.as_deref().unwrap_or(&target.tab_id);
        let matches = |worker: &crate::agentctl::journal::bots::BotWorker| {
            worker.session == session
                && worker.device == target.device
                && worker.group_origin.as_ref() == Some(&origin)
        };
        if bot.workers.iter().any(matches) {
            bots.change_checked(&origin.bot, |record| {
                for worker in record.workers.iter_mut().filter(|worker| matches(worker)) {
                    worker.group_origin = None;
                    worker.opened_by_session = Some(home.to_owned());
                }
            })
            .map_err(Fail::Tool)?;
        }
        drop(bots);
        let mut store = self.items();
        if let Some(row) = store.session_owner(target.device.as_deref(), session)
            && row.bot == origin.bot
            && row.work.as_ref().is_some_and(|work| {
                work.authorized()
                    && work.names(session)
                    && work.device == target.device
                    && work.origin.as_ref() == Some(&origin)
            })
        {
            let id = row.id.clone();
            store
                .change(&id, |item| {
                    item.origin = None;
                    if let Some(work) = &mut item.work {
                        work.origin = None;
                        work.requested_by = home.to_owned();
                    }
                })
                .map_err(super::items::item_store_error)?;
        }
        Ok(())
    }

    /// Worker cards and terminal watch alerts bypass the report mailbox. They
    /// still belong to the same public turn queue as a question or a blocker.
    pub(in crate::agentctl::service) async fn worker_alert(
        &self,
        tab: &ControlTab,
        mut mail: Mail,
    ) -> R<()> {
        let delivery = delivery_for(mail.kind);
        if delivery.trigger_turn
            && let Some(origin) = self.worker_group(tab)
        {
            mail.group_origin = Some(origin);
            let Some(home) = self.group_alert_home(&mail).await? else {
                return Ok(());
            };
            mail.group_origin = None;
            self.mail_session(&home, mail, true).await;
            return Ok(());
        }
        self.host
            .mail(&mail.to, &mail_text(&mail), &mail_details(&mail), delivery)
            .await
    }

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
        let tab_id = if let Some(origin) = self.worker_group(tab) {
            // Never pin a surviving group to Home, or a departed member to its old thread.
            let session = if self.group_valid(&origin) {
                self.group_chat(&origin)
            } else {
                home
            };
            session.and_then(|path| holder(state, tab, &path).map(|open| open.tab_id.clone()))
        } else {
            [
                linked.and_then(|(_, opener)| opener),
                item.map(|(_, requested_by)| requested_by),
                home,
            ]
            .into_iter()
            .flatten()
            .filter(|session| !session.is_empty() && session != path)
            .find_map(|session| holder(state, tab, &session).map(|open| open.tab_id.clone()))
        };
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
