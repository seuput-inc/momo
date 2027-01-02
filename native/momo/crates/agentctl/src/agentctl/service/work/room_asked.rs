//! A paired device's group asks one of this computer's bots (control-tools.md › Bots, items and rooms › Groups and
//! rooms, a paired host's bot as a member). The question goes to a chat of the bot's own for that group, as one of a
//! group here does, and never to its home chat (a device from before those chats names none: its question goes there).
//! The question waits in the mail outbox. Its route and receipt in `Across.asked` let a bot's post find its way back
//! after either side restarts. Only the device still watching that question can resume it. It sends the bot its next
//! question once `roomAskState` says the turn of the one before is over (`room_runs.rs` `room_watch`), so it waits
//! for no word this computer could lose.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::super::AgentControl;
use super::super::fail::{R, fail};
use super::super::host::for_session;
use super::super::text::{NEEDS_ACCOUNT, SIGN_IN, account_error};
use super::super::types::RunOutcome;
use super::bots::{WAKING, session_mail_details};
use super::bots_share::{AskedRoom, AskedTurn, Fate};
use super::room_runs::{
    INTERRUPTED, QUIET_INSTRUCTION, RoomReply, STOP_WATCH_MS, goes_on, pending_step,
};
use super::rooms::{Roster, room_mail};
use crate::agentctl::journal::bots::BotRecord;
use crate::agentctl::journal::mail_outbox::{MailAnswer, OutboxMail};
use crate::agentctl::journal::rooms::{GroupOrigin, Omission};
use crate::agentctl::rules::mail::mail_text;

/// The field of a question's mail that names its place (`AwayAsk`).
pub(super) const AWAY_FIELD: &str = "roomAway";

/// Whose question a mail in the outbox is: a device's group's to a bot of this computer.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AwayAsk {
    room: String,
    bot: String,
    /// It went to a chat of the bot's for that group. Kept here, as nothing tells that chat from any other home chat
    /// once the owner made it one.
    #[serde(default)]
    room_chat: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    folders: Option<AskedFolders>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct AskedFolders {
    #[serde(default, skip_serializing_if = "Value::is_null")]
    route: Value,
    #[serde(default)]
    one_way: bool,
    device: String,
    author: String,
    receipts: Vec<String>,
    omitted: momo_remote::remote::attachments::Omissions,
    lines_hash: String,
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
        Self::takes_messages(&bot)?;
        let (room, name) = (text("room"), text("roomName"));
        if room.is_empty() || text("mailId").is_empty() {
            return fail("roomAsk needs room and mailId.");
        }
        // Even an already acknowledged mail must present its own receipts.
        let folders = self.question_folder_lines(request, device).await?;
        {
            let mut across = self.across();
            if across
                .asked_by(&bot.id, room)
                .is_some_and(|owner| owner != device)
            {
                return fail("That question belongs to another computer.");
            }
            across.follow(&bot);
            if let Some(turn) = across.turn(&bot.id, room, text("mailId")) {
                return Ok(if turn.room_chat {
                    json!({"asked":true,"chat":turn.chat})
                } else {
                    json!({"asked":true})
                });
            }
        }
        let files = if folders.is_empty() {
            self.asked_files(request, device).await?
        } else {
            self.asked_files(&json!({"files":request["uploadedFiles"]}), device)
                .await?
        };
        let own = request.get("chat").is_some();
        let input = if let Some(id) = request.get("followupId") {
            if !own || request["collectPosts"] != true {
                return fail("A group follow-up needs its own room chat.");
            }
            Some(self.followup_input(
                id.as_str().unwrap_or_default(),
                room,
                &bot.id,
                Some(device),
                text("mailId"),
            )?)
        } else {
            None
        };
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
            let home = Self::message_home(&bot)?;
            (home.to_owned(), None)
        };
        if self.host.port().is_closed() {
            return fail(INTERRUPTED);
        }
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
            request["collectPosts"] == true,
        );
        if own && let Some(seq) = request["roomSeq"].as_u64().filter(|seq| *seq > 0) {
            let mut across = self.across();
            if let Some(turn) = across.turn(&bot.id, room, text("mailId")) {
                turn.origin = Some(GroupOrigin {
                    host: Some(device.into()),
                    bot: bot.id.clone(),
                    room: room.into(),
                    seq,
                    created_at: text("roomCreatedAt").into(),
                });
                turn.followup = input.is_some();
                across.save_asked();
            }
        }
        // Keep a blocked request on this host under its original quota receipt. A later authenticated
        // status request can open the same conversation when the account becomes available.
        let fresh = handle.is_some();
        let resume = if own && !fresh {
            self.room_resume(&bot, &chat)
        } else {
            Ok(handle)
        };
        let tab = match resume {
            Err(_) => None,
            Ok(handle) => match self.reach_bot_chat(&chat, handle.as_ref()).await {
                Ok(tab) => tab,
                // Only a freshly allocated chat has no saved identity to reach on a later pass.
                Err(error) if fresh => return Err(error),
                Err(error) => {
                    eprintln!("[bots] could not reach {chat}: {}", error.message());
                    None
                }
            },
        };
        let chat = if own {
            let _ = self.host.fresh().await;
            self.take_group_model(&bot.id, chat.clone(), tab.as_deref())
                .await
                .ok()
                .flatten()
                .unwrap_or(chat)
        } else {
            chat
        };
        let chat = chat.as_str();
        let media = self.room_media(&files, chat).await;
        let from = format!("the group {name} on {device_name}");
        let words = format!(
            "{}{folders}{}{}",
            text("text"),
            media.note,
            input.as_deref().unwrap_or_default()
        );
        let mut mail = room_mail(text("mailId"), &from, &words, self.now());
        mail.attachments.clone_from(&media.set);
        mail.instruction = Some(format!(
            "Answer only with momo_room {{\"action\":\"post\",\"room\":\"{room}\",\"text\":…}}. \
             Never mix an owner reply and a task. For both, post twice in order. First post the owner's answer \
             without @names, then a separate task starting with @Name. {QUIET_INSTRUCTION}"
        ));
        if input.is_some() {
            mail.instruction = Some(format!(
                "Momo posts your final reply in this room. {QUIET_INSTRUCTION}"
            ));
        }
        let asked = AwayAsk {
            room: room.to_owned(),
            bot: bot.id.clone(),
            room_chat: own,
            folders: (!folders.is_empty()).then(|| AskedFolders {
                route: request["groupFolders"]["folderRoute"].clone(),
                one_way: self.across().copies.host(device).is_none(),
                device: device.to_owned(),
                author: request["groupFolders"]["author"]
                    .as_str()
                    .unwrap_or_default()
                    .into(),
                receipts: serde_json::from_value(request["groupFolders"]["receipts"].clone())
                    .unwrap_or_default(),
                omitted: serde_json::from_value(request["groupFolders"]["omitted"].clone())
                    .unwrap_or_default(),
                lines_hash: super::rooms::version(&folders),
            }),
        };
        let mut details = session_mail_details(&mail, chat);
        details[AWAY_FIELD] = json!(asked);
        let content = mail_text(&mail);
        // An older peer has no roster metadata. Keep its full question.
        if own && let Ok(roster) = serde_json::from_value::<Roster>(request["roomRoster"].clone()) {
            roster.attach(&mail, &content, &mut details, Some((device, &bot)));
        }
        let kept = OutboxMail {
            id: mail.id.clone(),
            session_path: chat.to_owned(),
            device: None,
            from: None,
            from_device: None,
            content,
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
        if self.host.port().is_closed() {
            return fail(INTERRUPTED);
        }
        // Stopped while its chat was opening.
        if self
            .across()
            .turn(&bot.id, room, &kept.id)
            .is_none_or(|turn| turn.stopped)
        {
            return Ok(answer);
        }
        // Kept first and sent from there, now or by a later pass: a stop has one place to take it back from.
        if let Some(outbox) = self.host.outbox() {
            outbox.keep(kept.clone());
        }
        if let Some(tab) = tab
            && let Some(answer) = self
                .away_hand(
                    &asked,
                    &tab,
                    &kept,
                    false,
                    &request["groupFolders"]["folderRoute"],
                )
                .await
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
    pub(super) fn still_asked_in(&self, bot: &str, chat: &str, room_chat: bool) -> bool {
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
        // The tab may wake after its device disconnected and stopped the group. For a device that
        // collects replies, its next status read confirms that an unsent question still belongs there.
        if self
            .across()
            .turn(&asked.bot, &asked.room, &mail.id)
            .is_some_and(|turn| turn.needs_confirmation())
        {
            return None;
        }
        self.away_hand(asked, tab_id, mail, false, &Value::Null)
            .await
    }

    async fn away_hand(
        &self,
        asked: &AwayAsk,
        tab_id: &str,
        mail: &OutboxMail,
        confirmed: bool,
        live_route: &Value,
    ) -> Option<MailAnswer> {
        let gate = self.room_gate(&asked.room, &asked.bot);
        let _entry = gate.try_lock().ok()?;
        let chat = &mail.session_path;
        let wanted = |turn: &AskedTurn| {
            !turn.stopped
                && !turn.over
                && !turn.posted
                && if confirmed {
                    turn.needs_confirmation() && !turn.retried
                } else {
                    !turn.restored
                }
        };
        {
            let mut across = self.across();
            let Some(turn) = across.turn(&asked.bot, &asked.room, &mail.id) else {
                // A legacy outbox entry has no authenticated return route.
                self.host.outbox()?.discard(&mail.id);
                return None;
            };
            if !wanted(turn) {
                return None;
            }
        }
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
        // One that is with the chat already goes again only to be counted.
        let mail = if with_it || !asked.room_chat {
            mail.clone()
        } else {
            self.mail_on_group_model(&asked.bot, tab_id, mail)
                .await
                .ok()??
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
        let pin = self.host.pin_at(tab_id, chat, None);
        if let Some(saved) = &asked.folders {
            // A one-way link has no subscription. Its original owner must
            // confirm the same open question now, including after a restart.
            let subscribed = self.across().copies.host(&saved.device).is_some();
            if !subscribed && saved.one_way && live_route.is_null() {
                return None;
            }
            let request = json!({"room":asked.room,"id":asked.bot,"mailId":mail.id,
                "chat":chat,"files":[null],"groupFolders":{"folderRoute":saved.route,"author":saved.author,"receipts":saved.receipts,"omitted":saved.omitted}});
            let same_route = || {
                let across = self.across();
                across.asked_by(&asked.bot, &asked.room) == Some(saved.device.as_str())
                    && (across.copies.host(&saved.device).is_some()
                        || (saved.one_way && !live_route.is_null() && live_route == &saved.route))
            };
            let valid = if same_route() {
                match self.question_folder_lines(&request, &saved.device).await {
                    Err(error)
                        if error.has_code(super::room_files::WAIT_FOR_ROSTER) && same_route() =>
                    {
                        return None;
                    }
                    Ok(lines) => same_route() && super::rooms::version(&lines) == saved.lines_hash,
                    Err(_) => false,
                }
            } else {
                false
            };
            if !valid {
                if !with_it {
                    self.host.outbox()?.discard(&mail.id);
                }
                return None;
            }
        }
        // Its pictures took time to read: the chat may have become the home meanwhile.
        if !still(self, chat) {
            return None;
        }
        let tab = self.chat_tab(chat);
        let busy = tab.as_ref().is_some_and(|tab| tab.busy || goes_on(tab));
        let before = tab.and_then(|tab| tab.last_run);
        let was = {
            let mut across = self.across();
            let turn = across.turn(&asked.bot, &asked.room, &mail.id)?;
            if !wanted(turn)
                || (turn.followup && busy && !turn.sent && !turn.taken)
                || (confirmed && (busy || turn.sent && before.is_some()))
            {
                return None;
            }
            if confirmed {
                turn.retried |= turn.restored || turn.sent;
                turn.restored = false;
                turn.sent = false;
            }
            let was = across.hand(&asked.bot, &asked.room, &mail.id, before.as_ref(), busy);
            if was == Some(false) {
                across.save_asked();
            }
            was
        };
        let (content, details) = (&mail.content, &mail.details);
        let sent = self
            .host
            .send_mail_with(tab_id, content, details, mail.delivery, &images);
        let answer = for_session(pin, sent).await;
        // A replacement service may already own the journal. It will probe the saved attempt.
        if self.host.port().is_closed() {
            return None;
        }
        let stop = {
            let mut across = self.across();
            let turn = across.turn(&asked.bot, &asked.room, &mail.id);
            let stop = turn.is_some_and(|turn| {
                match &answer {
                    Ok(Some(_)) => turn.taken = true,
                    // Nobody took it. After an error the chat may have.
                    Ok(None) => turn.sent = was == Some(true),
                    Err(_) => {}
                }
                turn.stopped && turn.own && turn.sent
            });
            if was == Some(false) {
                across.save_asked();
            }
            stop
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

    /// Only an authenticated poll for a still-open question can restart its mail. An old outbox on its
    /// own does not tell us whether the owner stopped or deleted the room while disconnected.
    async fn resume_asked(&self, bot: &BotRecord, room: &str, turn: &AskedTurn, route: &Value) {
        if turn.retried
            || turn.posted
            || turn.stopped
            || turn.over
            || !turn.room_chat
            || !turn.recent(self.now())
            || self.host.port().is_closed()
        {
            return;
        }
        let Some(chat) = self.kept_room_chat(bot, &turn.chat) else {
            return;
        };
        let Some(outbox) = self.host.outbox() else {
            return;
        };
        let kept = outbox
            .kept_for(&chat)
            .into_iter()
            .find(|mail| mail.id == turn.mail);
        let Some(mail) = kept else { return };
        let Some(asked) =
            AwayAsk::of(&mail).filter(|ask| ask.room == room && ask.bot == bot.id && ask.room_chat)
        else {
            return;
        };
        let Ok(handle) = self.room_resume(bot, &chat) else {
            return;
        };
        if let Ok(Some(tab)) = self.reach_bot_chat(&chat, handle.as_ref()).await {
            self.away_hand(&asked, &tab, &mail, true, route).await;
        }
    }

    /// The status receipt includes any posts that may have been lost in transit. Only the computer that
    /// asked can read or stop this turn. A negative receipt is distinct from a turn that failed.
    pub async fn room_ask_state(&self, request: &Value, device: &str) -> R<Value> {
        let text = |key: &str| request.get(key).and_then(Value::as_str).unwrap_or("");
        let bot = self.bot_named(text("id"))?;
        let (room, mail) = (text("room"), text("mailId"));
        let known = {
            let mut across = self.across();
            if across
                .asked_by(&bot.id, room)
                .is_some_and(|owner| owner != device)
            {
                return fail("That question belongs to another computer.");
            }
            across.follow(&bot);
            across.turn(&bot.id, room, mail).cloned()
        };
        let Some(known) = known else {
            return Ok(json!({"over":true,"state":"failed","error":INTERRUPTED,"missing":true}));
        };
        if known.stopped {
            return Ok(json!({"over":true,"state":"stopped"}));
        }
        let mut result = if let Some(end) = &known.result {
            end.clone()
        } else {
            self.asked_result(&bot, room, &known, request).await
        };
        if known.result.is_none()
            && let Some(receipts) = self
                .send_room_pictures(device, room, &bot.id, &result["uiMessages"])
                .await?
        {
            result["roomPictures"] = receipts;
        }
        if self.host.port().is_closed() {
            return fail(INTERRUPTED);
        }
        let mut across = self.across();
        let Some(turn) = across.turn(&bot.id, room, mail) else {
            return fail(INTERRUPTED);
        };
        if turn.stopped {
            return Ok(json!({"over":true,"state":"stopped"}));
        }
        let done = result["over"] == true && turn.result.is_none();
        if done {
            turn.over = true;
            turn.pending_ui.clear();
            turn.pending_layout = Default::default();
            turn.result = Some(result.clone());
            if let Some(outbox) = self.host.outbox() {
                outbox.discard(mail);
            }
        }
        if turn.room_chat {
            result["chat"] = json!(turn.chat);
        }
        let previous = turn.posts.len();
        if let Some(received) = request["received"].as_array() {
            turn.posts.retain(|post| !received.contains(&post["id"]));
        }
        if !turn.posts.is_empty() {
            // Keep each answer below the wire limit even at the maximum post length.
            const BATCH: usize = 4;
            result["posts"] = json!(&turn.posts[..BATCH.min(turn.posts.len())]);
            if turn.posts.len() > BATCH {
                result["over"] = json!(false);
            }
        }
        if done || previous != turn.posts.len() {
            across.save_asked();
        }
        Ok(result)
    }

    async fn asked_result(
        &self,
        bot: &BotRecord,
        room: &str,
        known: &AskedTurn,
        request: &Value,
    ) -> Value {
        let resume = request["observeOnly"] != true;
        let ended = |state: &str, error: Option<&str>| {
            let error = error.map(|error| {
                if error.contains("[needs_auth]") {
                    SIGN_IN
                } else if account_error(error) {
                    NEEDS_ACCOUNT
                } else {
                    error
                }
            });
            json!({ "over": true, "state": state, "error": error })
        };
        let _ = self.host.fresh().await;
        let chat = &known.chat;
        if !known.taken && self.host.holds(chat, None) {
            return ended("failed", Some(&format!("{} is paused.", bot.name)));
        }
        let tab = self.chat_tab(chat);
        let idle = !tab.as_ref().is_some_and(|tab| tab.busy || goes_on(tab));
        if tab
            .as_ref()
            .is_some_and(|tab| goes_on(tab) || known.room_chat && pending_step(tab))
            && self.still_asked_in(&bot.id, chat, known.room_chat)
        {
            return json!({ "over": false });
        }
        let cut_off = tab.as_ref().is_some_and(|tab| tab.cut_off.is_some());
        let last = tab.as_ref().and_then(|tab| tab.last_run.as_ref());
        let now = self.now();
        if !known.sent
            && !known.taken
            && known.room_chat
            && known.recent(now)
            && !known.posted
            && self.still_asked_in(&bot.id, chat, true)
            && idle
        {
            let check = if let Some(tab) = tab.as_ref().filter(|_| resume) {
                self.take_group_model(&bot.id, chat.clone(), Some(&tab.tab_id))
                    .await
                    .map(|_| ())
            } else {
                self.room_resume(bot, chat).map(|_| ())
            };
            if let Err(error) = check {
                let why = if error.has_code("needs_auth") {
                    SIGN_IN
                } else {
                    NEEDS_ACCOUNT
                };
                return json!({"over":false, "error":why});
            }
        }
        let fate = self
            .across()
            .turn(&bot.id, room, &known.mail)
            .map_or(Fate::Lost, |turn| turn.fate(last, idle, now));
        let mut result = match fate {
            // The owner made its chat the home, or deleted it: whatever runs there is not the group's to wait for.
            Fate::Open if !self.still_asked_in(&bot.id, chat, known.room_chat) => {
                ended("failed", Some("Its chat was closed."))
            }
            Fate::Open
                if known.restored && idle && (known.posted || !known.pending_ui.is_empty()) =>
            {
                ended("passed", None)
            }
            Fate::Open if cut_off => ended("failed", Some(INTERRUPTED)),
            Fate::Open => {
                if resume
                    && known.needs_confirmation()
                    && idle
                    && (!known.sent || last.is_none())
                    && !bot.paused
                {
                    self.resume_asked(bot, room, known, &request["folderRoute"])
                        .await;
                }
                json!({ "over": false })
            }
            Fate::Lost => ended("failed", Some(INTERRUPTED)),
            Fate::Over => match last {
                Some(last) if last.stop_reason == "aborted" => ended("stopped", None),
                Some(last) if last.stop_reason == "error" => {
                    let why = last
                        .error_message
                        .as_deref()
                        .filter(|why| !why.trim().is_empty());
                    ended("failed", Some(why.unwrap_or("Its turn failed.")))
                }
                _ => ended("passed", None),
            },
        };
        // Keep the final cards in the same durable receipt as the outcome. They might have been
        // updated after the last explicit post, or be the entire answer. Never export a home chat.
        if result["state"] == "passed"
            && known.room_chat
            && known.sent
            && self.still_asked_in(&bot.id, chat, true)
        {
            let ui =
                match tab {
                    Some(tab) => {
                        let (reply, mut ui) = self
                            .room_result(
                                &tab,
                                &known.mail,
                                &known.pending_ui,
                                &known.pending_layout,
                                tab.last_run.as_ref().filter(|_| fate == Fate::Over),
                            )
                            .await;
                        if known.followup {
                            // The room host can collect a public answer only for an event this
                            // computer originated. Receipt and chat must both still match.
                            if known.posted
                                || !self.still_asked_in(&bot.id, chat, true)
                                || !self.across().turn(&bot.id, room, &known.mail).is_some_and(
                                    |t| t.followup && !t.posted && !t.stopped && t.chat == *chat,
                                )
                            {
                                return result;
                            }
                            match reply {
                                RoomReply::Text(text) => result["followupText"] = json!(text),
                                RoomReply::Quiet
                                    if tab
                                        .last_run
                                        .as_ref()
                                        .and_then(|run| run.reply.as_deref())
                                        .is_some_and(|s| !s.trim().is_empty()) =>
                                {
                                    return result;
                                }
                                RoomReply::Quiet => ui.layout = Default::default(),
                                RoomReply::Withheld(why) => {
                                    result["unposted"] = json!(true);
                                    result["unpostedReason"] = json!(why);
                                    return result;
                                }
                            }
                            ui.put(&mut result);
                            return result;
                        }
                        // Only the room knows who asked. A paired bot must explicitly post
                        // its text. Keep its private words here even after another post succeeded.
                        let skipped = match reply {
                            RoomReply::Withheld(why) => {
                                ui.layout = Default::default();
                                Some(why)
                            }
                            RoomReply::Text(text)
                                if (known.posted || !ui.visible)
                                    && ui.layout.is_empty()
                                    && !known.posts.iter().any(|post| post["text"] == text) =>
                            {
                                Some(Omission::Paired)
                            }
                            _ => None,
                        };
                        if let Some(why) = skipped {
                            result["unposted"] = json!(true);
                            result["unpostedReason"] = json!(why);
                        }
                        ui
                    }
                    None => super::room_ui::RoomUi::saved(
                        known.pending_ui.clone(),
                        known.pending_layout.clone(),
                    ),
                };
            ui.put(&mut result);
        }
        result
    }

    /// A paired device stopped its group (`roomAskStop {id, room, mailId}`): a question still waiting here is withdrawn.
    /// The outbox keeps a mail until the chat's journal has it, so one that is still there can be at work already: the
    /// turn stops whether or not it was, but only while it is the one that question started and its chat is the group's.
    pub async fn room_ask_stop(&self, request: &Value, device: &str) -> R<Value> {
        let text = |key: &str| request.get(key).and_then(Value::as_str).unwrap_or("");
        let bot = self.bot_named(text("id"))?;
        let (room, mail) = (text("room"), text("mailId"));
        {
            let mut across = self.across();
            if across.asked_by(&bot.id, room) != Some(device) {
                return fail("That question belongs to another computer.");
            }
            let Some(turn) = across.turn(&bot.id, room, mail) else {
                return Ok(json!({"stopped":true}));
            };
            if turn.stopped || turn.over {
                return Ok(json!({"stopped":true}));
            }
            turn.stopped = true;
            turn.posts.clear();
            turn.pending_ui.clear();
            turn.pending_layout = Default::default();
            across.save_asked();
        }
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
