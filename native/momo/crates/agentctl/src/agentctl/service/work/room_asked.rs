//! A paired device's group asks one of this computer's bots (control-tools.md › Bots, items and rooms › Groups and
//! rooms, a paired host's bot as a member). The question goes to a chat of the bot's own for that group, as one of a
//! group here does, and never to its home chat (a device from before those chats names none: its question goes there).
//! The device keeps which chat it is, so nothing of its groups is kept here. The question waits in the mail outbox like
//! any mail and is kept in `Across.asked`, by which the bot's post finds its way back. The device sends a bot its next
//! question once `roomAskState` says the turn of the one before is over (`room_runs.rs` `room_watch`), so it waits
//! for no word this computer could lose.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::super::AgentControl;
use super::super::fail::{R, fail};
use super::super::host::for_session;
use super::super::types::RunOutcome;
use super::bots::{WAKING, session_mail_details};
use super::bots_share::{AskedRoom, AskedTurn, Fate};
use super::room_runs::{INTERRUPTED, STOP_WATCH_MS, goes_on};
use super::rooms::room_mail;
use crate::agentctl::journal::bots::BotRecord;
use crate::agentctl::journal::mail_outbox::{MailAnswer, OutboxMail};
use crate::agentctl::rules::mail::mail_text;

/// The field of a question's mail that names its place (`AwayAsk`).
const AWAY_FIELD: &str = "roomAway";

/// Whose question a mail in the outbox is: a device's group's to a bot of this computer.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AwayAsk {
    room: String,
    bot: String,
    /// It went to a chat of the bot's for that group. Kept here, as nothing tells that chat from any other home chat
    /// once the owner made it one.
    #[serde(default)]
    room_chat: bool,
}

impl AwayAsk {
    pub(super) fn of(mail: &OutboxMail) -> Option<AwayAsk> {
        serde_json::from_value(mail.details.get(AWAY_FIELD)?.clone()).ok()
    }
}

impl AgentControl {
    /// A paired device's group asks one of this computer's bots (`roomAsk {id, room, roomName, mailId, text, chat?,
    /// whole?, files?}`, `files`: the paths the text names, sent before with `roomFile`): the question goes to the bot's
    /// chat for that group (`away_chat`) as the device's own room would put it, and the bot's post to that room goes
    /// back to the device (`AskedRoom`). The answer names the chat. The same mail id asked again is handed over once.
    pub async fn room_ask_here(
        &self,
        request: &Value,
        device: &str,
        device_name: &str,
    ) -> R<Value> {
        let text = |key: &str| request.get(key).and_then(Value::as_str).unwrap_or("");
        let bot = self.bot_named(text("id"))?;
        Self::takes_messages(&bot, Some(device), Some(device_name))?;
        let (room, name) = (text("room"), text("roomName"));
        if room.is_empty() || text("mailId").is_empty() {
            return fail("roomAsk needs room and mailId.");
        }
        let files = self.asked_files(request, device).await?;
        let own = request.get("chat").is_some();
        let (chat, handle) = if own {
            match self.away_chat(&bot, request).await? {
                Some(found) => found,
                None => {
                    return Ok(json!({
                        "refused": format!("{}'s chat for the group is gone.", bot.name),
                        "fromStart": true,
                    }));
                }
            }
        } else {
            let home = Self::message_home(&bot, Some(device), Some(device_name))?;
            (home.to_owned(), None)
        };
        self.across().remember(
            AskedRoom {
                bot: bot.id.clone(),
                room: room.to_owned(),
                name: name.to_owned(),
                device: device.to_owned(),
                device_name: device_name.to_owned(),
                turns: Vec::new(),
            },
            text("mailId"),
            &chat,
            own,
        );
        let tab = match self.reach_chat(&chat, handle.as_ref()).await {
            Ok(tab) => tab,
            // Only the handle opens a chat made just now, and no later pass has it.
            Err(error) if handle.is_some() => return Err(error),
            Err(error) => {
                eprintln!("[bots] could not reach {chat}: {}", error.message());
                None
            }
        };
        let chat = if own {
            let _ = self.host.fresh().await;
            self.take_group_model(&bot.id, chat.clone(), tab.as_deref())
                .await
                .unwrap_or(chat)
        } else {
            chat
        };
        let chat = chat.as_str();
        let media = self.room_media(&files, chat).await;
        let from = format!("the group {name} on {device_name}");
        let words = format!("{}{}", text("text"), media.note);
        let mut mail = room_mail(text("mailId"), &from, &words, self.now());
        mail.attachments.clone_from(&media.set);
        mail.instruction = Some(format!(
            "Answer only with momo_room {{\"action\":\"post\",\"room\":\"{room}\",\"text\":…}}. \
             Never mix an owner reply and a task. For both, post twice in order. First post the owner's answer \
             without @names, then a separate task starting with @Name. Post nothing when you have nothing to add."
        ));
        let asked = AwayAsk {
            room: room.to_owned(),
            bot: bot.id.clone(),
            room_chat: own,
        };
        let mut details = session_mail_details(&mail, chat);
        details[AWAY_FIELD] = json!(asked);
        let kept = OutboxMail {
            id: mail.id.clone(),
            session_path: chat.to_owned(),
            device: None,
            from: None,
            from_device: None,
            content: mail_text(&mail),
            details,
            delivery: WAKING,
            attachments: media.set,
            attachments_corrupt: false,
            at: mail.at,
        };
        let answer = if own {
            json!({ "asked": true, "chat": chat })
        } else {
            json!({ "asked": true })
        };
        // Stopped while its chat was opening.
        let stopped = |turn: &mut AskedTurn| turn.stopped;
        if self
            .across()
            .turn(&bot.id, room, &kept.id)
            .is_some_and(stopped)
        {
            return Ok(answer);
        }
        // Kept first and sent from there, now or by a later pass: a stop has one place to take it back from.
        if let Some(outbox) = self.host.outbox() {
            outbox.keep(kept.clone());
        }
        if let Some(tab) = tab
            && let Some(answer) = self.away_redeliver(&asked, &tab, &kept).await
            && answer.duplicate
            && answer.journaled
            && let Some(outbox) = self.host.outbox()
        {
            outbox.settle(&kept.id);
        }
        Ok(answer)
    }

    /// The chat of `bot` for the group of a device's question, and the handle that opens one made now: the one this
    /// question went to before, the one the device names (`chat`), else a new one. None when that needs the room from
    /// its start and the question does not bring it (`whole`).
    async fn away_chat(
        &self,
        bot: &BotRecord,
        request: &Value,
    ) -> R<Option<(String, Option<Value>)>> {
        let text = |key: &str| request.get(key).and_then(Value::as_str).unwrap_or("");
        let went = {
            let mut across = self.across();
            across.follow(bot);
            let turn = across.turn(&bot.id, text("room"), text("mailId"));
            turn.map(|turn| turn.chat.clone())
        };
        let named = went.as_deref().unwrap_or(text("chat"));
        if let Some(chat) = self.kept_room_chat(bot, named) {
            return Ok(Some((chat, None)));
        }
        if request["whole"] != true {
            return Ok(None);
        }
        self.new_room_chat(bot).await.map(Some)
    }

    /// Whether a device's question to `bot` may still go into `chat`, and its stop may end a turn there. One that went to
    /// a chat of the group's (`room_chat`) may not once that is the home chat or gone; an older device's went to the
    /// home chat to begin with.
    fn still_asked_in(&self, bot: &str, chat: &str, room_chat: bool) -> bool {
        let bots = self.bots();
        !room_chat
            || bots
                .find(bot)
                .is_some_and(|bot| bot.room_chat(chat).is_some())
    }

    /// Hands a device's kept question to the tab `tab_id` of its chat. None: it waits on, for a chat that sleeps or for
    /// the end of a turn the device stopped (its gate is held), or it was stopped, or its chat is the group's no more
    /// and it is withdrawn (`room_ask_state` tells the device).
    pub(super) async fn away_redeliver(
        &self,
        asked: &AwayAsk,
        tab_id: &str,
        mail: &OutboxMail,
    ) -> Option<MailAnswer> {
        let gate = self.room_gate(&asked.room, &asked.bot);
        let _entry = gate.try_lock().ok()?;
        let chat = &mail.session_path;
        let still = |control: &AgentControl, chat: &str| {
            let ours = control.still_asked_in(&asked.bot, chat, asked.room_chat);
            if !ours && let Some(outbox) = control.host.outbox() {
                outbox.discard(&mail.id);
            }
            ours
        };
        if !still(self, chat) {
            return None;
        }
        if self.host.holds(chat, None) || self.host.start_for_mail(tab_id, mail.delivery) {
            return None;
        }
        let busy = self.chat_tab(chat).is_some_and(|tab| tab.busy);
        let with_it = {
            let mut across = self.across();
            let turn = across.turn(&asked.bot, &asked.room, &mail.id);
            turn.is_some_and(|turn| turn.taken || turn.sent && busy)
        };
        // One that is with the chat already goes again only to be counted; the home chat takes no group's model.
        let mail = if with_it || !asked.room_chat {
            mail.clone()
        } else {
            self.mail_on_group_model(&asked.bot, tab_id, mail).await?
        };
        let mail = &mail;
        let chat = &mail.session_path;
        let images = match self.host.stored_images_p(mail.attachments.as_ref()).await {
            Ok(images) => images,
            Err(problem) => {
                // It never goes without what it promised: the device hears that it was lost.
                eprintln!("[bots] question {} withdrawn: {}", mail.id, problem.0);
                self.host.outbox()?.discard(&mail.id);
                return None;
            }
        };
        // Its pictures took time to read: the chat may have become the home meanwhile.
        if !still(self, chat) {
            return None;
        }
        let tab = self.chat_tab(chat);
        let busy = tab.as_ref().is_some_and(|tab| tab.busy || goes_on(tab));
        let before = tab.and_then(|tab| tab.last_run);
        let was = {
            let mut across = self.across();
            // One of an earlier launch is known no more, and is handed over all the same.
            let turn = across.turn(&asked.bot, &asked.room, &mail.id);
            if turn.is_some_and(|turn| turn.stopped) {
                return None;
            }
            across.hand(&asked.bot, &asked.room, &mail.id, before.as_ref(), busy)
        };
        let pin = self.host.pin_at(tab_id, chat, None);
        let (content, details) = (&mail.content, &mail.details);
        let sent = self
            .host
            .send_mail_with(tab_id, content, details, mail.delivery, &images);
        let answer = for_session(pin, sent).await;
        let stop = {
            let mut across = self.across();
            let turn = across.turn(&asked.bot, &asked.room, &mail.id);
            turn.is_some_and(|turn| {
                match &answer {
                    Ok(Some(_)) => turn.taken = true,
                    // Nobody took it. After an error the chat may have.
                    Ok(None) => turn.sent = was == Some(true),
                    Err(_) => {}
                }
                turn.stopped && turn.own && turn.sent
            })
        };
        if stop {
            // Stopped while it was on its way (`room_ask_stop`).
            self.stop_asked(&asked.bot, chat, asked.room_chat, before)
                .await;
            return None;
        }
        answer
            .inspect_err(|error| {
                eprintln!(
                    "[bots] mail {} not handed over: {}",
                    mail.id,
                    error.message()
                );
            })
            .ok()
            .flatten()
    }

    /// Stops the turn a device's question runs in `chat`, waiting for it to start and then to end: what the device asks
    /// next must not go into a turn that is ending. Under the member's gate. A chat that is the home by then goes on.
    async fn stop_asked(&self, bot: &str, chat: &str, room_chat: bool, before: Option<RunOutcome>) {
        let still = |control: &AgentControl| control.still_asked_in(bot, chat, room_chat);
        self.stop_chat_run(chat, before, still).await;
        if still(self) {
            self.when_idle(chat).await;
        }
    }

    async fn when_idle(&self, chat: &str) {
        let idle = self.host.wait_for(Some(STOP_WATCH_MS), |state| {
            let mut tabs = state.tabs.iter();
            let tab =
                tabs.find(|tab| tab.device.is_none() && tab.session_path.as_deref() == Some(chat));
            tab.is_none_or(|tab| !tab.busy).then_some(())
        });
        idle.await;
    }

    /// Whether the turn of a device's question is over (`roomAskState {id, room, mailId}`), and how it ended: `passed`
    /// (what the bot posted, the device has), `stopped` or `failed` with why. A question this launch does not know is
    /// lost.
    pub async fn room_ask_state(&self, request: &Value) -> R<Value> {
        let text = |key: &str| request.get(key).and_then(Value::as_str).unwrap_or("");
        let bot = self.bot_named(text("id"))?;
        let (room, mail) = (text("room"), text("mailId"));
        self.across().follow(&bot);
        let ended = |state: &str, error: Option<&str>| {
            Ok(json!({ "over": true, "state": state, "error": error }))
        };
        let _ = self.host.fresh().await;
        let known = self
            .across()
            .turn(&bot.id, room, mail)
            .map(|turn| (turn.chat.clone(), turn.taken, turn.room_chat));
        let Some((chat, taken, room_chat)) = known else {
            return ended("failed", Some(INTERRUPTED));
        };
        let withdraw = || {
            if let Some(outbox) = self.host.outbox() {
                outbox.discard(mail);
            }
        };
        if !taken && self.host.holds(&chat, None) {
            withdraw();
            if let Some(turn) = self.across().turn(&bot.id, room, mail) {
                turn.stopped = true;
            }
            return ended("failed", Some(&format!("{} is paused.", bot.name)));
        }
        let tab = self.chat_tab(&chat);
        let idle = !tab.as_ref().is_some_and(|tab| tab.busy || goes_on(tab));
        let last = tab.and_then(|tab| tab.last_run);
        let now = self.now();
        let fate = self
            .across()
            .turn(&bot.id, room, mail)
            .map_or(Fate::Lost, |turn| turn.fate(last.as_ref(), idle, now));
        match fate {
            // The owner made its chat the home, or deleted it: whatever runs there is not the group's to wait for.
            Fate::Open if !self.still_asked_in(&bot.id, &chat, room_chat) => {
                withdraw();
                ended("failed", Some("Its chat was closed."))
            }
            Fate::Open => Ok(json!({ "over": false })),
            Fate::Lost => {
                withdraw();
                ended("failed", Some(INTERRUPTED))
            }
            Fate::Over => {
                // Under the name its chat had before, no journal would settle it any more.
                withdraw();
                match last {
                    Some(last) if last.stop_reason == "aborted" => ended("stopped", None),
                    Some(last) if last.stop_reason == "error" => {
                        let why = last.error_message.filter(|why| !why.trim().is_empty());
                        ended("failed", Some(why.as_deref().unwrap_or("Its turn failed.")))
                    }
                    _ => ended("passed", None),
                }
            }
        }
    }

    /// A paired device stopped its group (`roomAskStop {id, room, mailId}`): a question still waiting here is withdrawn.
    /// The outbox keeps a mail until the chat's journal has it, so one that is still there can be at work already: the
    /// turn stops whether or not it was, but only while it is the one that question started and its chat is the group's.
    pub async fn room_ask_stop(&self, request: &Value) -> R<Value> {
        let text = |key: &str| request.get(key).and_then(Value::as_str).unwrap_or("");
        let bot = self.bot_named(text("id"))?;
        let (room, mail) = (text("room"), text("mailId"));
        if let Some(outbox) = self.host.outbox() {
            outbox.discard(mail);
        }
        let _ = self.host.fresh().await;
        self.across().follow(&bot);
        let stopped = Ok(json!({ "stopped": true }));
        let chat = self
            .across()
            .turn(&bot.id, room, mail)
            .map(|turn| (turn.chat.clone(), turn.room_chat));
        let Some((chat, room_chat)) = chat else {
            return stopped;
        };
        let last = self.chat_tab(&chat).and_then(|tab| tab.last_run);
        let running = {
            let mut across = self.across();
            across.turn(&bot.id, room, mail).is_some_and(|turn| {
                turn.look(last.as_ref());
                turn.stopped = true;
                // One that never reached the chat has no turn there, whatever that runs now.
                turn.sent && turn.own
            })
        };
        if !running || !self.still_asked_in(&bot.id, &chat, room_chat) {
            return stopped;
        }
        // Held until the turn is over: what the device asks next waits for that. One being handed over this moment is
        // stopped where it is (`away_redeliver`).
        let gate = self.room_gate(room, &bot.id).try_lock_owned();
        let at_once = self.stop_chat(&chat).await;
        if let Ok(entry) = gate {
            let control = self.clone();
            tokio::spawn(async move {
                if at_once {
                    control.when_idle(&chat).await;
                } else {
                    control.stop_asked(&bot.id, &chat, room_chat, last).await;
                }
                drop(entry);
                control.redeliver_mail_now().await;
            });
        }
        stopped
    }
}
