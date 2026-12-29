//! One model for a whole group (control-tools.md › Bots, items and rooms › Groups and rooms): the owner picks it in the
//! group's input box (`roomModel {id, device?, model}`), and every member runs on it.
//!
//! - A pick names a backend, a model and a level, never an account: each member's own computer finds an account of its
//!   own that has the model (`botModel`, what the group's computer sends a paired host). The answer lists the members
//!   that could not take it (`roomModelNotSet`); every other one has it.
//! - New chats, Home and each room chat take the pick independently. An idle chat takes it now, a closed or busy
//!   one owes it until its next turn. A blocked question stays in the room or outbox until the model is available.

use std::path::Path;
use std::sync::Arc;

use futures_util::future::join_all;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::super::AgentControl;
use super::super::fail::{Fail, R, fail};
use super::super::host::{Deadline, for_session};
use super::super::text::{NEEDS_ACCOUNT, SIGN_IN};
use super::super::types::TabStatus;
use super::bot_home::stored_native;
use super::room_runs::goes_on;
use super::rooms::{GONE, Member, refuse};
use crate::accounts::{
    AccountModelDescriptor, AccountStatus, RegisteredAccount, SetTabSelectionRequest,
};
use crate::agent::{BackendId, ResumeHandle};
use crate::agentctl::journal::bots::{BotRecord, GroupModel};
use crate::agentctl::journal::mail_outbox::OutboxMail;
use crate::sidecar::omp_model_selector;

/// The owner's pick for a group, and the same for one bot on its own computer.
pub(super) const ROOM_MODEL: &str = "roomModel";
pub(super) const BOT_MODEL: &str = "botModel";
/// The reply's members that do not run on the pick: `[{bot, name, reason}]`.
pub(super) const NOT_SET: &str = "roomModelNotSet";
/// Why one does not: its computer is away, has an older Momo or no account with the model, or did not take it.
const OFFLINE: &str = "offline";
const OLD: &str = "old";
const MISSING: &str = "missing";
const FAILED: &str = "failed";
/// How long a chat that went on under another account is waited for to say its new name.
const NAMED_MS: u64 = 10_000;
const FIELD_MAX: usize = 300;

pub(super) fn needs_account() -> Fail {
    Fail::Other {
        code: Some("needs_account".into()),
        message: NEEDS_ACCOUNT.into(),
    }
}

pub struct ChatModelChange {
    pub selection: SetTabSelectionRequest,
    effort: Option<String>,
    bot: String,
    chat: String,
    due: Option<Pick>,
}

/// What a bot runs on, in words every computer understands.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pick {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    backend: Option<BackendId>,
    model_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sub_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    effort: Option<String>,
}

impl Pick {
    fn of(bot: &BotRecord) -> Option<Self> {
        let rest = bot.group_model.clone().unwrap_or_default();
        Some(Self {
            backend: bot.backend,
            model_id: bot.model.clone()?,
            sub_provider: rest.sub_provider,
            effort: rest.effort,
        })
    }
}

fn picked(model: &Value) -> R<(BackendId, Pick)> {
    let short = |text: &str| !text.is_empty() && text.len() <= FIELD_MAX;
    let pick: Option<Pick> = serde_json::from_value(model.clone()).ok();
    let pick = pick.filter(|pick| {
        crate::agent::concrete_model(&pick.model_id).is_some()
            && short(&pick.model_id)
            && pick.sub_provider.as_deref().is_none_or(short)
            && pick.effort.as_deref().is_none_or(short)
    });
    match pick {
        Some(pick) => match pick.backend {
            Some(backend) => Ok((backend, pick)),
            None => fail("Name the backend the model runs on."),
        },
        None => fail("Name one model."),
    }
}

/// The default a bot without a model of its own runs on: this computer's coordinator.
pub(super) fn own_coordinator(profile: &Path) -> Option<Value> {
    let registry = crate::accounts::registry_for_dir(profile);
    let chosen = registry
        .orchestration_get()
        .ok()?
        .config
        .default_coordinator?;
    let account = registry.get_account(&chosen.account_id)?;
    serde_json::to_value(Pick {
        backend: Some(account.backend),
        model_id: chosen.model_id,
        sub_provider: chosen.sub_provider,
        effort: chosen.effort,
    })
    .ok()
}

/// What new chats of `bot` run on (`Bot.runs`), as every computer's views show it.
pub(super) fn runs_on(bot: &BotRecord, coordinator: Option<&Value>) -> Option<Value> {
    let Some(pick) = Pick::of(bot) else {
        let default = coordinator?;
        let own = bot.backend.map(|backend| json!(backend));
        return own
            .is_none_or(|own| own == default["backend"])
            .then(|| default.clone());
    };
    serde_json::to_value(pick).ok()
}

/// The row of `account` that `pick` names.
fn offered<'a>(account: &'a RegisteredAccount, pick: &Pick) -> Option<&'a AccountModelDescriptor> {
    let provider = pick.sub_provider.as_deref();
    let mut rows = account.cached_models.iter();
    if account.backend == BackendId::Omp {
        // Omp's models are named `provider/id`, also where a row keeps the two apart.
        let named = selector(pick);
        return rows
            .find(|row| omp_model_selector(Some(&row.id), row.sub_provider.as_deref()) == named);
    }
    rows.find(|row| {
        row.answers_to(&pick.model_id)
            && (provider.is_none() || provider == row.sub_provider.as_deref())
    })
}

fn selector(pick: &Pick) -> Option<String> {
    omp_model_selector(Some(&pick.model_id), pick.sub_provider.as_deref())
}

/// The account of `accounts` a bot takes `pick` with: one that lists it, the ready ones and the coordinator's first.
/// One whose list has not come yet may have it.
fn account_for<'a>(
    accounts: &'a [RegisteredAccount],
    backend: BackendId,
    pick: &Pick,
    coordinator: Option<&str>,
    verified: Option<&crate::accounts::AccountRegistry>,
) -> Option<&'a RegisteredAccount> {
    accounts
        .iter()
        .filter(|account| account.enabled && account.backend == backend)
        .filter(|account| account.cached_models.is_empty() || offered(account, pick).is_some())
        .filter(|account| {
            verified.is_none_or(|registry| {
                account.status == AccountStatus::Ready
                    && !account.cached_models.is_empty()
                    && registry
                        .resolve_session(&account.id)
                        .is_ok_and(|binding| binding.backend == backend)
            })
        })
        .min_by_key(|account| {
            (
                account.cached_models.is_empty(),
                account.status != AccountStatus::Ready,
                Some(account.id.as_str()) != coordinator,
            )
        })
}

impl AgentControl {
    fn accounts(&self) -> Option<Arc<crate::accounts::AccountRegistry>> {
        let profile = self.bots().profile().map(Path::to_owned)?;
        Some(crate::accounts::registry_for_dir(&profile))
    }

    /// The account of this computer that runs `pick`, and its level when the model has it.
    fn model_account(
        &self,
        backend: BackendId,
        pick: &Pick,
        recovery: bool,
    ) -> R<Option<(String, Option<String>)>> {
        let Some(registry) = self.accounts() else {
            return Ok(None);
        };
        let (accounts, orchestration) = registry.launch_snapshot().map_err(Fail::Tool)?;
        let coordinator = orchestration.default_coordinator;
        let coordinator = coordinator
            .as_ref()
            .map(|chosen| chosen.account_id.as_str());
        let account = account_for(
            &accounts,
            backend,
            pick,
            coordinator,
            recovery.then_some(&registry),
        );
        Ok(account.map(|account| {
            let level = pick.effort.clone().filter(|level| {
                offered(account, pick).is_none_or(|row| {
                    level == "auto" || row.reasoning_efforts.iter().any(|known| known == level)
                })
            });
            (account.id.clone(), level)
        }))
    }

    pub(super) fn transfer_model_available(&self, model: &Value) -> bool {
        let Ok((backend, pick)) = picked(model) else {
            return false;
        };
        matches!(self.model_account(backend,&pick,true),Ok(Some((_, level))) if level == pick.effort)
    }

    /// The owner's pick for a group of this computer: every member takes it, each on its own computer and all at once.
    /// The members that did not.
    pub(super) async fn set_room_model(&self, request: &Value) -> R<Value> {
        picked(&request["model"])?;
        let id = request["id"].as_str().unwrap_or("");
        let Some(room) = self.rooms().find(id).cloned() else {
            return refuse(GONE, "That group is gone.");
        };
        self.room_writable(&room.id)?;
        let members = self.room_members_of(&room);
        let each = members.iter().map(|member| async {
            let reason = self.member_model(member, &request["model"]).await?;
            Some(json!({ "bot": member.id, "name": member.name, "reason": reason }))
        });
        let not_set: Vec<Value> = join_all(each).await.into_iter().flatten().collect();
        self.bots_changed();
        Ok(Value::Array(not_set))
    }

    /// Why `member` did not take `model`; None when it did.
    async fn member_model(&self, member: &Member, model: &Value) -> Option<String> {
        let failed = |error: Fail| {
            eprintln!(
                "[rooms] {} keeps its model: {}",
                member.name,
                error.message()
            );
            Some(FAILED.to_owned())
        };
        let request = json!({ "action": BOT_MODEL, "id": member.id, "model": model });
        let Some(device) = &member.device else {
            return match self.set_group_model(&request).await {
                Ok(reason) => reason.map(str::to_owned),
                Err(error) => failed(error),
            };
        };
        let online = {
            let across = self.across();
            across.copies.host(device).is_some_and(|host| host.online)
        };
        if !online {
            return Some(OFFLINE.to_owned());
        }
        match self.host.bots_on(device, &request).await {
            Ok(answer) if answer["set"] == true => None,
            Ok(answer) => Some(answer["reason"].as_str().unwrap_or(FAILED).to_owned()),
            Err(error) if error.message().contains("cannot botModel") => Some(OLD.to_owned()),
            Err(error) => failed(error),
        }
    }

    /// A paired device's group picked a model for one of this computer's bots.
    pub(super) async fn group_model_here(&self, request: &Value) -> R<Value> {
        let reason = self.set_group_model(request).await?;
        Ok(json!({ "set": reason.is_none(), "reason": reason }))
    }

    async fn set_group_model(&self, request: &Value) -> R<Option<&'static str>> {
        let (backend, pick) = picked(&request["model"])?;
        let id = self.bot_named(request["id"].as_str().unwrap_or(""))?.id;
        let Some((_, effort)) = self.model_account(backend, &pick, false)? else {
            return Ok(Some(MISSING));
        };
        let model = match backend {
            BackendId::Omp => selector(&pick),
            _ => Some(pick.model_id.trim().to_owned()),
        };
        let rest = GroupModel {
            sub_provider: pick.sub_provider,
            effort,
        };
        let changed = self.bots().pick_group_model(&id, backend, model, rest);
        let Some(bot) = changed else {
            return fail("That bot is gone.");
        };
        self.bots_changed();
        // The open ones take it now, unseen by the answer: a switch to another account takes a while.
        for chat in &bot.model_due {
            let tab = self.chat_tab(chat).filter(|tab| tab.status.is_up());
            if let Some(tab) = tab.filter(|tab| !tab.busy) {
                let (control, id, chat) = (self.clone(), id.clone(), chat.clone());
                tokio::spawn(async move {
                    let _ = control.take_group_model(&id, chat, Some(&tab.tab_id)).await;
                });
            }
        }
        Ok(None)
    }

    /// The group model also determines the account of a newly created chat, before it has a lane.
    pub(super) fn group_account(&self, bot: &BotRecord) -> R<Option<String>> {
        let (Some(_), Some(backend), Some(pick)) = (&bot.group_model, bot.backend, Pick::of(bot))
        else {
            return Ok(None);
        };
        self.model_account(backend, &pick, false)?
            .map(|(id, _)| Some(id))
            .ok_or_else(needs_account)
    }

    fn registered_owner(&self, id: &str) -> R<Option<RegisteredAccount>> {
        let registry = self.accounts().ok_or_else(needs_account)?;
        let (accounts, _) = registry.launch_snapshot().map_err(|_| needs_account())?;
        Ok(accounts.into_iter().find(|account| account.id == id))
    }

    /// An explicit pick can move away from a login that can no longer start a session.
    /// Without a pick, only a removed login can be replaced when reopening the chat.
    pub(super) fn needs_selection(&self, bot: &BotRecord, handle: &ResumeHandle) -> R<bool> {
        if bot.owes_model(&handle.native_id) {
            return Ok(true);
        }
        let Some(id) = handle.account_id() else {
            return Ok(false);
        };
        let Some(account) = self.registered_owner(id)? else {
            return Ok(true);
        };
        if account.status == AccountStatus::NeedsAuth {
            return Err(Fail::Other {
                code: Some("needs_auth".into()),
                message: SIGN_IN.into(),
            });
        }
        if !account.enabled || account.backend != handle.backend {
            return Err(needs_account());
        }
        Ok(false)
    }

    /// Without a fast helper, a native room chat can use its own account just like a tab.
    pub(crate) fn room_speaker_model(
        &self,
        room: &crate::agentctl::journal::rooms::RoomRecord,
    ) -> Option<crate::accounts::AccountModelRef> {
        let speaker = &room.messages.last()?.author;
        let bot = self.bot_named(speaker).ok()?;
        let handle = self.chat_handle(&bot, room.threads.get(speaker)?)?;
        let profile = self.bots().profile()?.to_path_buf();
        let model_id = crate::agent::JournalStore::new(profile.join("agent-journals"))
            .resume_model(&handle, handle.account_id())
            .or(bot.model)?;
        Some(crate::accounts::AccountModelRef {
            account_id: handle.account_id()?.to_owned(),
            model_id,
            sub_provider: bot.group_model.and_then(|m| m.sub_provider),
            speed: Default::default(),
            effort: None,
        })
    }

    /// Prefer a verified live owner to old metadata. Never use another conversation in the folder.
    pub(super) fn chat_handle(&self, bot: &BotRecord, chat: &str) -> Option<ResumeHandle> {
        if !crate::schedules::rules::native_session_id(chat) || !bot.has_session(chat) {
            return None;
        }
        let mut handle = self
            .chat_tab(chat)
            .and_then(|tab| tab.native_handle)
            .filter(|h| h.native_id == chat && h.account_id().is_some())
            .or_else(|| {
                bot.home_handle
                    .clone()
                    .filter(|h| h.native_id == chat && bot.home.as_deref() == Some(chat))
            })
            .or_else(|| {
                self.bots()
                    .profile()
                    .and_then(|profile| stored_native(profile, bot, chat))
            })?;
        if handle.is_worker()
            || handle.native_id != chat
            || handle.cwd.as_deref().is_some_and(|cwd| {
                cwd.to_str()
                    .is_none_or(|cwd| !crate::agentctl::runtime::same_bot_cwd(cwd, &bot.folder))
            })
        {
            return None;
        }
        handle.cwd = Some(bot.folder.clone().into());
        Some(handle)
    }

    /// The ordinary catalog will not issue a resume handle for an unregistered account. A bot's
    /// verified conversation can still be opened as a waiting tab. The selection uses its saved
    /// transcript, never the removed owner's private session id on the replacement account.
    pub(super) fn room_resume(&self, bot: &BotRecord, chat: &str) -> R<Option<Value>> {
        let Some(handle) = self.chat_handle(bot, chat) else {
            return Ok(None);
        };
        if self.needs_selection(bot, &handle)? {
            self.chat_model_change(bot, chat, "", Some(&handle), None)?;
        } else if bot.home.as_deref() != Some(chat) {
            return Ok(None);
        }
        Ok(Some(json!(handle)))
    }

    /// A first open returns no id until ready, and waking an asleep tab can return
    /// tab_closed for a missing account. A waiting holder of this exact session can still switch.
    pub(super) async fn reach_bot_chat(
        &self,
        chat: &str,
        handle: Option<&Value>,
    ) -> R<Option<String>> {
        let reached = self.reach_chat(chat, handle).await;
        let _ = self.host.fresh().await;
        if (reached.as_ref().is_ok_and(Option::is_none)
            || reached
                .as_ref()
                .is_err_and(|error| error.has_code("tab_closed")))
            && let Some(tab) = self
                .chat_tab(chat)
                .filter(|held| matches!(held.status, TabStatus::Waiting | TabStatus::Error))
        {
            return Ok(Some(tab.tab_id));
        }
        reached
    }

    /// Work out a switch from the latest pick or, for a removed account, only the exact model the
    /// conversation used. A default account or an unpopulated catalog is no evidence it offers that model.
    fn chat_model_change(
        &self,
        bot: &BotRecord,
        chat: &str,
        tab: &str,
        handle: Option<&ResumeHandle>,
        live_model: Option<&str>,
    ) -> R<Option<ChatModelChange>> {
        let due = bot.owes_model(chat).then(|| Pick::of(bot)).flatten();
        let pick = if let Some(pick) = due.clone() {
            pick
        } else if let Some(handle) = handle
            && let Some(id) = handle.account_id()
            && self.registered_owner(id)?.is_none()
        {
            let model_id = live_model
                .and_then(crate::agent::concrete_model)
                .map(str::to_owned)
                .or_else(|| {
                    let profile = self.bots().profile()?.to_path_buf();
                    crate::agent::JournalStore::new(profile.join("agent-journals"))
                        .resume_model(handle, handle.account_id())
                })
                .or_else(|| {
                    bot.model
                        .clone()
                        .filter(|_| bot.backend.is_none_or(|backend| backend == handle.backend))
                })
                .ok_or_else(needs_account)?;
            let rest = bot
                .group_model
                .as_ref()
                .filter(|_| bot.model.as_ref() == Some(&model_id));
            Pick {
                backend: Some(handle.backend),
                model_id,
                sub_provider: rest.and_then(|rest| rest.sub_provider.clone()),
                effort: rest.and_then(|rest| rest.effort.clone()),
            }
        } else {
            // Registered accounts on open chats still go through the pool's normal turn-start rotation.
            return Ok(None);
        };
        let backend = pick.backend.ok_or_else(needs_account)?;
        let (account_id, effort) = self
            .model_account(backend, &pick, due.is_none())?
            .ok_or_else(needs_account)?;
        Ok(Some(ChatModelChange {
            selection: SetTabSelectionRequest {
                tab_id: tab.to_owned(),
                account_id,
                model_id: pick.model_id,
                sub_provider: pick.sub_provider,
            },
            bot: bot.id.clone(),
            chat: chat.to_owned(),
            effort,
            due,
        }))
    }

    /// A typed prompt already reserves its tab. The pool applies this selection with that reservation
    /// before it checks quota, so both checks refer to the model the owner picked.
    pub fn bot_model_for_turn(
        &self,
        cwd: &str,
        chat: &str,
        tab: &str,
        handle: Option<&ResumeHandle>,
        model: Option<&str>,
    ) -> Result<Option<ChatModelChange>, String> {
        let bot = self
            .bots()
            .of_folder(cwd)
            .filter(|bot| bot.model_chat(chat).as_deref() == Some(chat) && bot.has_session(chat))
            .cloned();
        let Some(bot) = bot else { return Ok(None) };
        self.chat_model_change(&bot, chat, tab, handle, model)
            .map_err(|error| error.message().to_string())
    }

    /// A successful switch may rename a chat. A newer pick, even for another backend with the same id, still waits.
    /// None means the level is still unconfirmed. No turn may start on that selection.
    pub async fn bot_model_applied(&self, change: ChatModelChange) -> Option<String> {
        let ChatModelChange {
            selection,
            effort,
            bot,
            chat,
            due,
        } = change;
        let tab = &selection.tab_id;
        // A model switch alone cannot release room mail when the level was refused or unanswered.
        let applied = if let Some(level) = effort {
            let set = json!({ "type": "set_thinking_level", "level": level });
            self.host
                .command(tab, &set, Deadline::Ms(self.tuning.state_timeout_ms))
                .await
                .is_ok_and(|reply| reply.success)
        } else {
            true
        };
        let current = || self.bots().find(&bot)?.model_chat(&chat);
        self.host
            .wait_for(Some(NAMED_MS), |state| {
                let held = state.tabs.iter().find(|held| held.tab_id == *tab);
                let now = current();
                held.is_none_or(|held| held.session_path == now)
                    .then_some(())
            })
            .await;
        let now = current().unwrap_or(chat);
        if !applied {
            return None;
        }
        if let Some(due) = due {
            self.finish_model_pick(&bot, &now, &due);
        }
        Some(now)
    }

    fn finish_model_pick(&self, bot: &str, chat: &str, due: &Pick) {
        self.bots().change(bot, |bot| {
            if bot.group_model.is_some()
                && Pick::of(bot).as_ref() == Some(due)
                && let Some(now) = bot.model_chat(chat)
            {
                bot.model_due = bot
                    .model_due
                    .iter()
                    .filter(|chat| bot.model_chat(chat).is_some_and(|path| path != now))
                    .cloned()
                    .collect();
            }
        });
    }

    /// A direct Home selection wins there only on success. Serialize with idle switches.
    /// A group picked during the switch is the newer explicit choice.
    pub async fn manual_home_pick(&self, cwd: &str, chat: &str) -> Option<impl FnOnce() + use<>> {
        let (id, pick, gate) = {
            let mut bots = self.bots();
            let bot = bots
                .of_folder(cwd)
                .filter(|bot| bot.home.as_deref() == Some(chat) && bot.owes_model(chat))?;
            let id = bot.id.clone();
            let pick = Pick::of(bot)?;
            let gate = bots.home_gate(&id)?;
            (id, pick, gate)
        };
        let guard = gate.lock_owned().await;
        let (control, chat) = (self.clone(), chat.to_owned());
        Some(move || {
            let _guard = guard;
            control.finish_model_pick(&id, &chat, &pick);
        })
    }

    /// A closed Home waits for its owner to open it. An open one can become idle, or gain a usable account.
    pub(super) async fn take_home_models(&self) {
        let homes: Vec<_> = self
            .bots()
            .all()
            .iter()
            .filter_map(|bot| {
                let home = bot.home.as_ref()?;
                let tab = self.chat_tab(home)?;
                (!tab.busy
                    && !goes_on(&tab)
                    && (bot.owes_model(home)
                        || matches!(tab.status, TabStatus::Waiting | TabStatus::Error)))
                .then(|| (bot.id.clone(), home.clone(), tab.tab_id))
            })
            .collect();
        join_all(homes.into_iter().map(|(id, home, tab)| async move {
            let _ = self.take_group_model(&id, home, Some(&tab)).await;
        }))
        .await;
    }

    /// None while the chat is still starting or busy. The same check runs for a kept question,
    /// since its owner or its chosen model can change while the question waits.
    pub(super) async fn take_group_model(
        &self,
        bot: &str,
        chat: String,
        tab: Option<&str>,
    ) -> R<Option<String>> {
        let gate = self
            .bots()
            .home_gate(bot)
            .ok_or_else(|| Fail::Tool("Bot unavailable".into()))?;
        let _guard = gate.lock().await;
        let record = self.bot_named(bot)?;
        let Some(now) = record.model_chat(&chat) else {
            return Ok(None);
        };
        let held = self.chat_tab(&now);
        if held.as_ref().is_some_and(|tab| tab.busy || goes_on(tab)) {
            return Ok(None);
        }
        let handle = self.chat_handle(&record, &now);
        let due = record.owes_model(&now);
        let needs_selection = match &handle {
            Some(handle) => self.needs_selection(&record, handle)?,
            None => due,
        };
        if !needs_selection {
            return Ok((!held.as_ref().is_some_and(|held| {
                matches!(held.status, TabStatus::Starting | TabStatus::Restarting)
            }))
            .then_some(now));
        }
        let Some(tab) = held.as_ref().map(|held| held.tab_id.as_str()).or(tab) else {
            return Ok(None);
        };
        if held.as_ref().is_some_and(|held| {
            !held.status.is_up() && !matches!(held.status, TabStatus::Error | TabStatus::Waiting)
        }) {
            return Ok(None);
        }
        let live = if let Some(held) = held.as_ref().filter(|held| !due && held.status.is_up()) {
            for_session(
                held.pin(),
                self.state_data(held, json!({"type":"get_state", "brief":true})),
            )
            .await
        } else {
            None
        };
        let model = live
            .as_ref()
            .and_then(|state| state["model"]["id"].as_str());
        let Some(change) = self.chat_model_change(&record, &now, tab, handle.as_ref(), model)?
        else {
            return Ok(Some(now));
        };
        let request = json!(&change.selection);
        if let Err(error) = self.host.ask::<Value>("selectModel", request).await {
            let _ = self.host.fresh().await;
            if self
                .chat_tab(&now)
                .is_some_and(|tab| tab.busy || goes_on(&tab))
            {
                return Ok(None);
            }
            eprintln!("[rooms] selection failed: {}", error.message());
            return Err(needs_account());
        }
        let Some(now) = self.bot_model_applied(change).await else {
            return Ok(None);
        };
        let due = self
            .bots()
            .find(bot)
            .is_some_and(|bot| bot.owes_model(&now));
        Ok((!due).then_some(now))
    }

    pub(super) async fn mail_on_group_model(
        &self,
        bot: &str,
        tab_id: &str,
        mail: &OutboxMail,
    ) -> R<Option<OutboxMail>> {
        let Some(chat) = self
            .take_group_model(bot, mail.session_path.clone(), Some(tab_id))
            .await?
        else {
            return Ok(None);
        };
        let mut mail = mail.clone();
        if chat != mail.session_path {
            mail.details["itemSession"] = json!(chat);
            mail.session_path = chat;
        }
        Ok(Some(mail))
    }
}
