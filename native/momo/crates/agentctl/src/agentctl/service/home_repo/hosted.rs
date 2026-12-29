//! Only a host-owned bot Home or its current local item worker can use
//! explicit Home tools from the computer peer window.
use super::{
    AgentControl, AgentDenial, Authority, BackendId, ControlTab, Error, HostState, Result,
    assignment, current, window_id,
};
use crate::agentctl::journal::bots::BotRecord;
use crate::relock::Relock;
use std::collections::HashMap;

/// Supplied in process by the desktop pool, never decoded from a tab or a request.
#[derive(Clone)]
pub struct HomePeer {
    pub device: String,
    pub link: u64,
    pub lane: String,
    pub session: String,
    pub stock_id: Option<String>,
    pub native_home: Option<String>,
    pub live: Authority,
}

impl AgentControl {
    pub fn set_home_peers(&self, peers: HashMap<String, HomePeer>) {
        *self.home.peers.relock() = peers;
    }
}

fn registered_home(state: &HostState, bot: &BotRecord, chat: &ControlTab, peer: &HomePeer) -> bool {
    // An ordinary session observed in the folder can populate bot.home.
    // Require the host's stock pin or the registered native resume identity too.
    match chat.backend {
        None | Some(BackendId::Omp) => peer.stock_id.as_deref().is_some_and(|id| {
            !id.is_empty()
                && state.deleted_local_id(id).is_none()
                && std::path::Path::new(&peer.session).is_absolute()
                && (bot
                    .chat_pins
                    .iter()
                    .any(|pin| pin.path == peer.session && pin.id == id)
                    || bot
                        .peer_create
                        .as_ref()
                        .and_then(|p| p.session_id.as_deref())
                        == Some(id))
        }),
        Some(backend) => bot
            .home_handle
            .as_ref()
            .zip(chat.native_handle.as_ref())
            .is_some_and(|(saved, live)| {
                peer.native_home.as_ref() == Some(&bot.id)
                    && !saved.is_worker()
                    && !live.is_worker()
                    && saved.backend == backend
                    && live.backend == backend
                    && saved.native_id == peer.session
                    && live.native_id == peer.session
                    && saved.account_id() == live.account_id()
            }),
    }
}

pub(super) fn pin(
    control: &AgentControl,
    state: &HostState,
    caller: &ControlTab,
    win: i64,
) -> Result<String> {
    let denied = Error::AgentDenied(AgentDenial::PeerWindow);
    let tab = state
        .tabs
        .iter()
        .find(|t| {
            t.tab_id == caller.tab_id
                && t.session_generation == caller.session_generation
                && t.session_path == caller.session_path
                && t.lane_tab == caller.lane_tab
                && t.process_tag == caller.process_tag
        })
        .ok_or(Error::Forbidden)?;
    let worker = assignment(control, tab);
    let chat = if worker.is_some() {
        let parent = state.parent_of(&tab.tab_id).ok_or(Error::Forbidden)?;
        state
            .tabs
            .iter()
            .find(|t| t.tab_id == parent)
            .ok_or(Error::Forbidden)?
    } else {
        tab
    };
    if window_id(state, chat, false) != Some(win)
        || !current(control, chat, &None)
        || chat.session_generation.is_none()
        || tab.session_generation.is_none()
        || chat.agent_worker
    {
        return Err(Error::Forbidden);
    }
    let peer = control
        .home
        .peers
        .relock()
        .get(&chat.tab_id)
        .cloned()
        .ok_or(Error::Forbidden)?;
    if !(peer.live)()
        || chat.lane_tab.as_ref() != Some(&peer.lane)
        || chat.session_path.as_ref() != Some(&peer.session)
        || state.deleted_at_path(&peer.session, None).is_some()
    {
        return Err(Error::Forbidden);
    }
    let bots = control.bots();
    let bot = bots
        .of_folder(&chat.cwd)
        .filter(|b| b.home.as_ref() == Some(&peer.session))
        .ok_or(denied)?;
    if !AgentControl::item_assigner_in(&bots, state, chat, &bot.id)
        || bot.moving.is_some()
        || bot.is_room_chat(&peer.session)
        || bot.superseded_sessions.contains_key(&peer.session)
        || chat.bot_chat_id.as_ref().is_some_and(|id| id != &bot.id)
        || bots
            .all()
            .iter()
            .any(|other| other.id != bot.id && other.has_session(&peer.session))
        || AgentControl::takes_messages(bot, Some(&peer.device), None).is_err()
        || !registered_home(state, bot, chat, &peer)
    {
        return Err(Error::Forbidden);
    }
    if worker.is_some()
        && bots.all().iter().any(|other| {
            other.id != bot.id
                && other.workers.iter().any(|w| {
                    w.device.is_none()
                        && (Some(&w.session) == tab.session_path.as_ref()
                            || w.session == tab.tab_id)
                })
        })
    {
        return Err(Error::Forbidden);
    }
    let bot_id = bot.id.clone();
    drop(bots);
    let effect = if let Some((id, generation)) = &worker {
        let items = control.items();
        let path = tab.session_path.as_deref().ok_or(Error::Forbidden)?;
        let work = items
            .get(id)
            .filter(|item| item.bot == bot_id && item.is_open())
            .and_then(|item| item.work.as_ref())
            .filter(|work| {
                work.authorized()
                    && work.device.is_none()
                    && work.generation == *generation
                    && work.requested_by == peer.session
                    && work.accepted_tab.as_ref() == Some(&tab.tab_id)
                    && work.session.as_deref() == Some(path)
                    && work
                        .process_tag
                        .as_ref()
                        .is_some_and(|tag| !tag.is_empty() && Some(tag) == tab.process_tag.as_ref())
                    && !work.effect_key.is_empty()
                    && tab.agent_worker
                    && tab
                        .opened_by_session
                        .as_ref()
                        .is_none_or(|s| s == &peer.session)
                    && state.deleted_at_path(path, None).is_none()
            })
            .ok_or(Error::Forbidden)?;
        Some(work.effect_key.clone())
    } else {
        None
    };
    // A ticket and queued proof belong to one connection and one dispatch.
    Ok(format!(
        "peer/{}",
        momo_base::sha256_hex(
            &serde_json::to_vec(&(
                peer.device,
                peer.link,
                peer.lane,
                peer.session,
                chat.session_generation,
                &chat.process_tag,
                bot_id,
                &tab.tab_id,
                &tab.lane_tab,
                tab.session_generation,
                worker,
                effect,
            ))
            .map_err(|_| Error::Forbidden)?
        )
    ))
}
