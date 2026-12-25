//! One model for a whole group (control-tools.md › Bots, items and rooms › Groups and rooms): the owner picks it in the
//! group's input box (`roomModel {id, device?, model}`), and every member runs on it.
//!
//! - A pick names a backend, a model and a level, never an account: each member's own computer finds an account of its
//!   own that has the model (`botModel`, what the group's computer sends a paired host). The answer lists the members
//!   that could not take it (`roomModelNotSet`); every other one has it.
//! - A member keeps it as its model for new chats (`BotRecord.model`, `backend`, `group_model`) and for its chats for
//!   groups. Its home chat goes on as it is: a group never changes one.
//! - An open group chat that is idle takes it at once. One at work or closed owes it (`BotRecord.model_due`) and takes
//!   it before its next question, which waits until the chat is up and idle, also in the outbox (`mail_on_group_model`).
//!   One that cannot take it then answers on the model it has, and owes it still.

use std::path::Path;
use std::sync::Arc;

use futures_util::future::join_all;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::super::AgentControl;
use super::super::fail::{Fail, R, fail};
use super::super::host::Deadline;
use super::rooms::{GONE, Member, refuse};
use crate::accounts::{AccountModelDescriptor, AccountStatus, RegisteredAccount};
use crate::agent::BackendId;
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
    let Some(model) = &bot.model else {
        let default = coordinator?;
        let own = bot.backend.map(|backend| json!(backend));
        return own
            .is_none_or(|own| own == default["backend"])
            .then(|| default.clone());
    };
    let rest = bot.group_model.clone().unwrap_or_default();
    serde_json::to_value(Pick {
        backend: bot.backend,
        model_id: model.clone(),
        sub_provider: rest.sub_provider,
        effort: rest.effort,
    })
    .ok()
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
) -> Option<&'a RegisteredAccount> {
    accounts
        .iter()
        .filter(|account| account.enabled && account.backend == backend)
        .filter(|account| account.cached_models.is_empty() || offered(account, pick).is_some())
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
    ) -> R<Option<(String, Option<String>)>> {
        let Some(registry) = self.accounts() else {
            return Ok(None);
        };
        let accounts = registry.list().map_err(Fail::Tool)?.accounts;
        let orchestration = registry.orchestration_get().map_err(Fail::Tool)?.config;
        let coordinator = orchestration.default_coordinator;
        let coordinator = coordinator
            .as_ref()
            .map(|chosen| chosen.account_id.as_str());
        let account = account_for(&accounts, backend, pick, coordinator);
        Ok(account.map(|account| {
            let level = pick.effort.clone().filter(|level| {
                offered(account, pick).is_none_or(|row| {
                    level == "auto" || row.reasoning_efforts.iter().any(|known| known == level)
                })
            });
            (account.id.clone(), level)
        }))
    }

    /// The owner's pick for a group of this computer: every member takes it, each on its own computer and all at once.
    /// The members that did not.
    pub(super) async fn set_room_model(&self, request: &Value) -> R<Value> {
        picked(&request["model"])?;
        let id = request["id"].as_str().unwrap_or("");
        let Some(room) = self.rooms().find(id).cloned() else {
            return refuse(GONE, "That group is gone.");
        };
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
        let Some((_, effort)) = self.model_account(backend, &pick)? else {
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
        for chat in &bot.room_chats {
            let tab = self.chat_tab(chat).filter(|tab| tab.status.is_up());
            if let Some(tab) = tab.filter(|tab| !tab.busy) {
                let (control, id, chat) = (self.clone(), id.clone(), chat.clone());
                tokio::spawn(async move {
                    control.take_group_model(&id, chat, Some(&tab.tab_id)).await;
                });
            }
        }
        Ok(None)
    }

    /// Puts the room chat `chat` of `bot`, open in `tab`, on the model the owner picked for the group, when it owes it.
    /// The chat as it is named afterwards: another account may go on with it under a new name. None while it owes the
    /// model and cannot take it yet: it is still starting, or runs a turn.
    pub(super) async fn take_group_model(
        &self,
        bot: &str,
        chat: String,
        tab: Option<&str>,
    ) -> Option<String> {
        let record = self.bots().find(bot).cloned();
        let Some(record) = record.filter(|bot| bot.owes_model(&chat)) else {
            return Some(chat);
        };
        // A tab opened just now may not be listed yet.
        let ready = || {
            self.chat_tab(&chat)
                .is_none_or(|tab| tab.status.is_up() && !tab.busy)
        };
        let tab = tab.filter(|_| ready())?;
        if let Err(error) = self.select_group_model(&record, tab).await {
            eprintln!("[rooms] {chat} keeps its model: {}", error.message());
            // Unless a turn began meanwhile, or it went down: then it is asked for again.
            let _ = self.host.fresh().await;
            return ready().then_some(chat);
        }
        // Another account goes on with the chat under a name its tab says a moment later.
        let current = || {
            let bots = self.bots();
            bots.find(bot)?.room_chat(&chat)
        };
        let named = self.host.wait_for(Some(NAMED_MS), |state| {
            let held = state.tabs.iter().find(|held| held.tab_id == tab);
            let now = current();
            held.is_none_or(|held| held.session_path == now)
                .then_some(())
        });
        named.await;
        let now = current().unwrap_or(chat);
        self.bots().change(bot, |bot| {
            // Another pick meanwhile is owed still.
            if bot.model == record.model && bot.group_model == record.group_model {
                let kept = |due: &String| bot.room_chat(due).is_some_and(|due| due != now);
                let due: Vec<String> = bot
                    .model_due
                    .iter()
                    .filter(|due| kept(due))
                    .cloned()
                    .collect();
                bot.model_due = due;
            }
        });
        Some(now)
    }

    /// The kept question `mail` to the room chat of `bot` that the tab `tab_id` holds, once that chat is on the model it
    /// owes: under the name the chat has then. None: it cannot take the model yet, and the question waits on.
    pub(super) async fn mail_on_group_model(
        &self,
        bot: &str,
        tab_id: &str,
        mail: &OutboxMail,
    ) -> Option<OutboxMail> {
        let chat = mail.session_path.clone();
        let chat = self.take_group_model(bot, chat, Some(tab_id)).await?;
        let mut mail = mail.clone();
        if chat != mail.session_path {
            mail.details["itemSession"] = json!(chat);
            mail.session_path = chat;
        }
        Some(mail)
    }

    async fn select_group_model(&self, bot: &BotRecord, tab: &str) -> R<()> {
        let (Some(backend), Some(model)) = (bot.backend, &bot.model) else {
            return Ok(());
        };
        let rest = bot.group_model.clone().unwrap_or_default();
        let pick = Pick {
            backend: Some(backend),
            model_id: model.clone(),
            sub_provider: rest.sub_provider,
            effort: rest.effort,
        };
        let Some((account, effort)) = self.model_account(backend, &pick)? else {
            return fail("No account of this computer has the model any more.");
        };
        let mut asked = json!({ "tabId": tab, "accountId": account, "modelId": pick.model_id });
        if let Some(provider) = &pick.sub_provider {
            asked["subProvider"] = json!(provider);
        }
        self.host.ask::<Value>("selectModel", asked).await?;
        let Some(level) = effort else {
            return Ok(());
        };
        let set = json!({ "type": "set_thinking_level", "level": level });
        let wait = Deadline::Ms(self.tuning.state_timeout_ms);
        let set = self.host.command(tab, &set, wait).await?;
        if !set.success {
            // The chat is on the model: its level is the lane's to say.
            eprintln!(
                "[rooms] {tab} keeps its level: {}",
                set.error.unwrap_or_default()
            );
        }
        Ok(())
    }
}
