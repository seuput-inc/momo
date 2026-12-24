//! How a bot group's question is asked and answered (control-tools.md › Bots, items and rooms › Groups and rooms).
//!
//! A member of this computer answers in a chat of its own for the room (`RoomRecord.threads`): an ordinary chat in the
//! bot's folder beside its home chat, so it has the bot's soul, memory, skills, model and permissions, and the home
//! chat never hears the room. Every question of a post is asked at once, each in its own task. The turn's last words
//! are the member's post (`settle_rooms`), whichever tools it used; what it posted itself with `momo_room` is not
//! posted twice, and a quiet result (`NO_REPLY`) ends its turn without a post.
//!
//! A turn is `asked` until its run ends. The run is known by the tab's last outcome (`ControlTab.last_run`) changing
//! after the question went in, so a relaunch that finds a delivered question without its run waits `LOST_MS` for it to
//! go on, then says so. A paired host's member is asked on its host (`roomAsk`) and answers with `momo_room` there.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde_json::{Value, json};

use super::super::AgentControl;
use super::super::fail::{R, fail};
use super::super::host::Deadline;
use super::super::types::{ControlTab, RunOutcome, TabStatus};
use super::bots::{WAKING, new_id};
use super::rooms::{Member, POST_MAX, ask_text, room_mail};
use crate::agentctl::journal::rooms::{RoomMessage, RoomRecord, RoomTurn};
use crate::agentctl::rules::rooms::{Budget, Mentions, handoffs, mentions};
use crate::aimemory::value::iso;
use crate::routines::room_feeds;
use crate::schedules::engine::quiet_result;

/// How long a question whose run is nowhere (a relaunch, a chat that never came back) waits before it reads failed.
const LOST_MS: f64 = 60_000.0;
/// How long a stop waits for the chat to start the turn it was just handed.
const STOP_WATCH_MS: u64 = 15_000;

/// One asked turn: the room, the post's `seq` and the bot.
type Ask = (String, u64, String);

/// A question handed to a member's chat in this launch.
#[derive(Clone, Debug)]
pub struct RoomRun {
    /// The outcome its chat showed before: another one is this question's.
    before: Option<RunOutcome>,
    /// It went into a turn already running, which may end before it reads the question.
    joined: bool,
    /// A tab held the chat since.
    held: bool,
    /// Found without its run (after a relaunch).
    found: bool,
    since: f64,
}

#[derive(Default)]
pub struct RoomRuns {
    runs: HashMap<Ask, RoomRun>,
    /// One question at a time enters a member's chat of a room: two quick posts never make two chats.
    gates: HashMap<(String, String), Arc<tokio::sync::Mutex<()>>>,
    settling: bool,
    again: bool,
}

/// What a look at a member's chat says of one question.
#[derive(Debug, PartialEq)]
enum Look {
    Wait,
    /// The turn it joined ended without it: the next one is its own.
    Next(Option<RunOutcome>),
    Ended(RunOutcome),
    Lost(String),
}

/// A turn that is not over: it goes on by itself.
fn goes_on(tab: &ControlTab) -> bool {
    tab.resuming || tab.scheduled_retry.is_some() || tab.awaiting_connection
}

fn look(run: &RoomRun, tab: Option<&ControlTab>, now: f64) -> Look {
    let late = now - run.since > LOST_MS;
    let interrupted = || Look::Lost("Its turn was interrupted.".to_owned());
    let Some(tab) = tab else {
        return if run.held {
            Look::Lost("Its chat was closed.".to_owned())
        } else if late {
            interrupted()
        } else {
            Look::Wait
        };
    };
    if matches!(tab.status, TabStatus::Error | TabStatus::Exited) {
        let why = tab.failure.clone().filter(|why| !why.trim().is_empty());
        return Look::Lost(why.unwrap_or_else(|| "Its chat stopped.".to_owned()));
    }
    if goes_on(tab) {
        return Look::Wait;
    }
    if let Some(outcome) = tab
        .last_run
        .as_ref()
        .filter(|now| run.before.as_ref() != Some(*now))
    {
        return if run.joined && tab.busy {
            Look::Next(tab.last_run.clone())
        } else {
            Look::Ended(outcome.clone())
        };
    }
    if tab.cut_off.is_some() || (run.found && !tab.busy && late) {
        return interrupted();
    }
    Look::Wait
}

/// What a member's post is in reply to.
struct Base {
    seq: u64,
    hops: u32,
    root: u64,
    turn: RoomTurn,
}

/// The newest question that reached `bot`, whatever became of it.
fn newest_ask(room: &RoomRecord, bot: &str) -> Option<Base> {
    room.messages.iter().rev().find_map(|message| {
        let turn = message
            .turns
            .iter()
            .find(|turn| turn.bot == bot && turn.delivered)?;
        Some(Base {
            seq: message.seq,
            hops: message.hops,
            root: message.root,
            turn: turn.clone(),
        })
    })
}

/// Where a member's post comes from, and which of its questions it ends.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Said<'a> {
    /// Its home chat or another of its chats: no question of the room's.
    Unasked,
    /// `momo_room` in its room chat, while its turn runs: the turn ends by itself.
    During,
    /// A paired host's member: every open question of it.
    Remote,
    /// The last words of the turn that answered these posts (`seq`).
    Final(&'a [u64]),
}

impl AgentControl {
    /// The groups as a page reads them: `threads` names each room chat as it is now (a provider confirms its id late).
    pub(super) fn rooms_view(&self) -> Value {
        let mut rooms = self.rooms().all().to_vec();
        let bots = self.bots();
        for room in &mut rooms {
            for (bot, thread) in &mut room.threads {
                if let Some(now) = bots
                    .find(bot)
                    .and_then(|bot| bot.superseded_sessions.get(thread))
                {
                    thread.clone_from(now);
                }
            }
        }
        serde_json::to_value(rooms).unwrap_or_else(|_| json!([]))
    }

    /// The chat of `room` that `bot` answers in, as it is named now.
    pub(super) fn room_chat(&self, room: &RoomRecord, bot: &str) -> Option<String> {
        let thread = room.threads.get(bot)?;
        let bots = self.bots();
        let now = bots.find(bot)?.superseded_sessions.get(thread).cloned();
        Some(now.unwrap_or_else(|| thread.clone()))
    }

    /// Posts `message` and asks each of `asked`, all at once and each in its own task: a slow start holds nobody back.
    pub(super) fn room_ask(
        &self,
        room_id: &str,
        mut message: RoomMessage,
        asked: Vec<Member>,
    ) -> R<()> {
        message.turns = asked
            .iter()
            .map(|member| turn_of(member, &message.at))
            .collect();
        let mut seq = 0;
        if self
            .rooms()
            .change(room_id, |record| seq = record.post(message))
            .is_none()
        {
            return fail("That group is gone.");
        }
        self.room_deliver_all(room_id, seq, asked);
        Ok(())
    }

    fn room_deliver_all(&self, room_id: &str, seq: u64, asked: Vec<Member>) {
        for member in asked {
            let (control, room_id) = (self.clone(), room_id.to_owned());
            tokio::spawn(async move { control.room_deliver(&room_id, seq, &member).await });
        }
    }

    /// Hands one question over; a reason it cannot be ends the member's turn with it.
    async fn room_deliver(&self, room_id: &str, seq: u64, member: &Member) {
        let gate = self
            .mem()
            .room_runs
            .gates
            .entry((room_id.to_owned(), member.id.clone()))
            .or_default()
            .clone();
        let _entry = gate.lock().await;
        if !self.room_asked(room_id, seq, &member.id) {
            return;
        }
        let asked = match &member.device {
            Some(device) => self.ask_remote(room_id, seq, member, device).await,
            None => self.ask_chat(room_id, seq, member).await,
        };
        if let Err(error) = asked {
            self.room_end(
                room_id,
                &[seq],
                &member.id,
                "failed",
                Some(error.message().to_string()),
            );
        }
        self.bots_changed();
    }

    /// Whether the question still waits for its member (a stop ends it before it is handed over).
    fn room_asked(&self, room_id: &str, seq: u64, bot: &str) -> bool {
        self.rooms().find(room_id).is_some_and(|room| {
            room.open_turns(Some(bot))
                .any(|(message, _)| message.seq == seq)
        })
    }

    /// The turn is `delivered` and the chat has seen the room up to it, unless it was stopped meanwhile.
    fn room_delivered(&self, room_id: &str, seq: u64, bot: &str) -> bool {
        let mut open = false;
        self.rooms().change(room_id, |record| {
            let turn = record
                .messages
                .iter_mut()
                .filter(|message| message.seq == seq)
                .flat_map(|message| message.turns.iter_mut())
                .find(|turn| turn.bot == bot && turn.open());
            if let Some(turn) = turn {
                turn.delivered = true;
                open = true;
                let seen = record.seen.entry(bot.to_owned()).or_default();
                *seen = seq.max(*seen);
            }
        });
        open
    }

    /// Ends the turns of `bot` on the posts `seqs`.
    fn room_end(&self, room_id: &str, seqs: &[u64], bot: &str, state: &str, error: Option<String>) {
        self.rooms().change(room_id, |record| {
            for turn in record
                .messages
                .iter_mut()
                .filter(|message| seqs.contains(&message.seq))
                .flat_map(|message| message.turns.iter_mut())
                .filter(|turn| turn.bot == bot && turn.open())
            {
                state.clone_into(&mut turn.state);
                turn.error.clone_from(&error);
            }
        });
        self.room_forget(room_id, seqs, bot);
    }

    /// Drops what this launch kept of the runs, and the live text once none is left.
    fn room_forget(&self, room_id: &str, seqs: &[u64], bot: &str) {
        let left = {
            let runs = &mut self.mem().room_runs.runs;
            runs.retain(|(room, seq, of), _| room != room_id || of != bot || !seqs.contains(seq));
            runs.keys()
                .any(|(room, _, of)| room == room_id && of == bot)
        };
        if !left {
            room_feeds::release(Some(room_id), Some(bot));
        }
    }

    /// A paired host's bot is asked on its host (`roomAsk`), which hands the same words to its home chat there.
    async fn ask_remote(&self, room_id: &str, seq: u64, bot: &Member, device: &str) -> R<()> {
        let host = self
            .across()
            .copies
            .host(device)
            .map(|copy| (copy.online, copy.name.clone()));
        let (online, host) = host.unwrap_or_else(|| (false, device.to_owned()));
        if !online {
            return fail(format!("{host} is offline: {} was not asked.", bot.name));
        }
        let Some(room) = self.rooms().find(room_id).cloned() else {
            return Ok(());
        };
        let Some(text) = ask_text(&room, seq, bot, &self.room_members_of(&room), false) else {
            return Ok(());
        };
        if !self.room_delivered(room_id, seq, &bot.id) {
            return Ok(());
        }
        self.host
            .bots_on(
                device,
                &json!({
                    "action": "roomAsk",
                    "id": bot.id,
                    "room": room.id,
                    "roomName": room.name,
                    "mailId": ask_id(room_id, seq, &bot.id),
                    "text": text,
                }),
            )
            .await
            .map(|_| ())
    }

    /// Asks a bot of this computer in its chat for the room.
    async fn ask_chat(&self, room_id: &str, seq: u64, member: &Member) -> R<()> {
        let (chat, handle) = self.room_thread(room_id, member).await?;
        let tab = self.reach_chat(&chat, handle.as_ref()).await?;
        let Some(room) = self.rooms().find(room_id).cloned() else {
            return Ok(());
        };
        let members = self.room_members_of(&room);
        let Some(text) = ask_text(&room, seq, member, &members, true) else {
            return Ok(());
        };
        let held = self.chat_tab(&chat);
        let run = RoomRun {
            before: held.as_ref().and_then(|tab| tab.last_run.clone()),
            joined: held.as_ref().is_some_and(|tab| tab.busy),
            held: held.is_some(),
            found: false,
            since: self.now(),
        };
        let ask = (room_id.to_owned(), seq, member.id.clone());
        self.mem().room_runs.runs.insert(ask, run);
        // Marked before it goes in: its turn can end before the mail's answer is back.
        if !self.room_delivered(room_id, seq, &member.id) {
            self.room_forget(room_id, &[seq], &member.id);
            return Ok(());
        }
        if let Some(tab) = &tab {
            room_feeds::bind(tab, room_id, &member.id);
        }
        self.bots_changed();
        let mut mail = room_mail(
            &ask_id(room_id, seq, &member.id),
            &format!("the group {}", room.name),
            &text,
            self.now(),
        );
        mail.instruction = Some(self.room_instruction(&room, seq, member));
        self.mail_chat(&chat, tab, mail, WAKING).await;
        Ok(())
    }

    /// The member's chat for the room and, for one made now, the handle that opens it. A chat that is gone (deleted, or
    /// given up before its provider named it) is made again and shown the room from its start.
    async fn room_thread(&self, room_id: &str, member: &Member) -> R<(String, Option<Value>)> {
        let bot = self.bot_named(&member.id)?;
        if bot.paused {
            return fail(format!("{} is paused.", bot.name));
        }
        let Some(room) = self.rooms().find(room_id).cloned() else {
            return fail("That group is gone.");
        };
        if let Some(chat) = self.room_chat(&room, &bot.id) {
            let gone = !bot.has_session(&chat)
                || self.host.state().deleted_at_path(&chat, None).is_some()
                || crate::sessions::deleted::has(&chat, None)
                || (crate::agent::journal::is_pending_native_id(&chat)
                    && self.chat_tab(&chat).is_none());
            if !gone {
                return Ok((chat, None));
            }
        }
        // The first chat of a bot without a home would become its home (`open_home_chat`): the room's stays its own.
        if !bot.home.as_deref().is_some_and(|home| {
            self.host.state().deleted_at_path(home, None).is_none()
                && !crate::sessions::deleted::has(home, None)
        }) {
            self.open_home_chat(&bot.id, false).await?;
        }
        let made = self.open_home_chat(&bot.id, true).await?;
        let Some(chat) = made["path"].as_str().map(str::to_owned) else {
            return fail(format!("{} could not open a chat.", bot.name));
        };
        self.rooms().change(room_id, |record| {
            record.threads.insert(bot.id.clone(), chat.clone());
            record.seen.remove(&bot.id);
        });
        let handle = Some(made["resumeHandle"].clone()).filter(|handle| !handle.is_null());
        Ok((chat, handle))
    }

    /// How a room chat answers, and whether it may still call another member.
    fn room_instruction(&self, room: &RoomRecord, seq: u64, member: &Member) -> String {
        let mut text = "Momo posts the last words of this turn in the room as your message, so answer the room there and nowhere else. End with a line NO_REPLY when you have nothing to add.".to_owned();
        let root = room
            .messages
            .iter()
            .find(|message| message.seq == seq)
            .map_or((0, 0), |message| (message.hops + 1, message.root));
        let left = Budget {
            hops: root.0,
            max_depth: room.max_handoff_depth,
            handed: 0,
            max_handoffs: room.max_handoffs_per_turn,
            chain: room.chain_asks(root.1),
        }
        .left();
        if room.members.iter().any(|id| *id != member.id) {
            text.push_str(if left > 0 {
                " Write @Name for a member only when it must answer next: that asks it."
            } else {
                " Leave out @names: this answer asks no other member."
            });
        }
        text
    }

    /// A member's post: kept once by its `id`, its questions end as `said` tells, and the members it @mentions are asked
    /// next while the budget lasts. The members asked.
    pub(super) fn member_post(
        &self,
        room_id: &str,
        bot: &Member,
        text: &str,
        id: Option<String>,
        said: Said<'_>,
    ) -> R<Vec<Member>> {
        let Some(room) = self.rooms().find(room_id).cloned() else {
            return fail("That group is gone.");
        };
        let id = id.unwrap_or_else(|| new_id("post"));
        let members = self.room_members_of(&room);
        let names: Vec<&str> = members.iter().map(|member| member.name.as_str()).collect();
        let called = mentions(text, &names);
        let author = members.iter().position(|member| member.id == bot.id);
        let at = iso(self.now().max(0.0) as u64);
        let mut posted = None;
        let mut ended = Vec::new();
        // One change: members answering at the same moment share the chain's budget.
        self.rooms().change(&room.id, |record| {
            if record.messages.iter().any(|message| message.id == id) {
                return;
            }
            let base = match said {
                Said::Unasked => None,
                _ => newest_ask(record, &bot.id),
            };
            let handed = hand_over(record, &members, author, &called, base.as_ref());
            for message in &mut record.messages {
                let seq = message.seq;
                for turn in message.turns.iter_mut().filter(|turn| turn.bot == bot.id) {
                    if base.as_ref().is_some_and(|base| base.seq == seq) {
                        turn.handed += handed.len() as u32;
                    }
                    if !turn.open() || !turn.delivered {
                        continue;
                    }
                    let ends = match said {
                        Said::Unasked => false,
                        Said::During => {
                            turn.posted = true;
                            false
                        }
                        Said::Remote => true,
                        Said::Final(seqs) => seqs.contains(&seq),
                    };
                    if ends {
                        "replied".clone_into(&mut turn.state);
                        ended.push(seq);
                    }
                }
            }
            let seq = record.post(RoomMessage {
                id: id.clone(),
                at: at.clone(),
                author: bot.id.clone(),
                name: bot.name.clone(),
                text: text.to_owned(),
                hops: base.as_ref().map_or(0, |base| base.hops + 1),
                root: base.as_ref().map_or(0, |base| base.root),
                turns: handed.iter().map(|member| turn_of(member, &at)).collect(),
                ..RoomMessage::default()
            });
            posted = Some((seq, handed));
        });
        self.room_forget(&room.id, &ended, &bot.id);
        let Some((seq, handed)) = posted else {
            return Ok(Vec::new());
        };
        self.room_deliver_all(&room.id, seq, handed.clone());
        self.bots_changed();
        Ok(handed)
    }

    // ---- how a turn ends ------------------------------------------------------------------------------------------------

    /// Looks at the rooms' running turns shortly, with main's state of this moment. Nothing to do costs nothing.
    pub fn schedule_rooms_settle(&self) {
        if !self.rooms_running() {
            return;
        }
        let service = Arc::downgrade(&self.0);
        tokio::spawn(async move {
            if let Some(control) = service.upgrade().map(AgentControl)
                && !control.host.port().is_closed()
            {
                let _ = control.host.fresh().await;
                control.settle_rooms().await;
            }
        });
    }

    fn rooms_running(&self) -> bool {
        self.rooms()
            .all()
            .iter()
            .any(|room| room.open_turns(None).next().is_some())
    }

    /// Ends every turn whose run ended, and posts its last words. Passes never overlap: one asked meanwhile runs once
    /// more after.
    pub(super) async fn settle_rooms(&self) {
        {
            let runs = &mut self.mem().room_runs;
            if runs.settling {
                runs.again = true;
                return;
            }
            runs.settling = true;
        }
        loop {
            if self.rooms_running() {
                self.settle_rooms_once().await;
            }
            let runs = &mut self.mem().room_runs;
            if !runs.again {
                runs.settling = false;
                break;
            }
            runs.again = false;
        }
    }

    async fn settle_rooms_once(&self) {
        let rooms: Vec<RoomRecord> = self
            .rooms()
            .all()
            .iter()
            .filter(|room| room.open_turns(None).next().is_some())
            .cloned()
            .collect();
        for room in rooms {
            let members = self.room_members_of(&room);
            let mut undelivered: Vec<(u64, Member)> = Vec::new();
            for member in &members {
                let mut waiting: Vec<u64> = Vec::new();
                for (message, turn) in room.open_turns(Some(&member.id)) {
                    if turn.delivered {
                        waiting.push(message.seq);
                    } else {
                        undelivered.push((message.seq, member.clone()));
                    }
                }
                if member.device.is_none() && !waiting.is_empty() {
                    self.settle_member(&room, member, &waiting).await;
                }
            }
            // Questions a relaunch cut off before they were handed over: their tasks died with that launch.
            for (seq, member) in undelivered {
                let gate = (room.id.clone(), member.id.clone());
                if !self.mem().room_runs.gates.contains_key(&gate) {
                    self.room_deliver_all(&room.id, seq, vec![member]);
                }
            }
        }
    }

    async fn settle_member(&self, room: &RoomRecord, member: &Member, waiting: &[u64]) {
        let now = self.now();
        let tab = self
            .room_chat(room, &member.id)
            .and_then(|chat| self.chat_tab(&chat));
        if let Some(tab) = &tab {
            room_feeds::bind(&tab.tab_id, &room.id, &member.id);
        }
        let mut ended: Option<RunOutcome> = None;
        let mut lost: Option<String> = None;
        let (mut done, mut gone) = (Vec::new(), Vec::new());
        for &seq in waiting {
            let ask = (room.id.clone(), seq, member.id.clone());
            let mut mem = self.mem();
            let run = mem.room_runs.runs.entry(ask).or_insert_with(|| RoomRun {
                before: tab.as_ref().and_then(|tab| tab.last_run.clone()),
                joined: false,
                held: false,
                found: true,
                since: now,
            });
            match look(run, tab.as_ref(), now) {
                Look::Wait => run.held |= tab.is_some(),
                Look::Next(before) => {
                    run.before = before;
                    run.joined = false;
                    run.held = true;
                }
                Look::Ended(outcome) => {
                    done.push(seq);
                    ended = Some(outcome);
                }
                Look::Lost(why) => {
                    gone.push(seq);
                    lost = Some(why);
                }
            }
        }
        if let Some(why) = lost {
            self.room_end(&room.id, &gone, &member.id, "failed", Some(why));
            self.bots_changed();
        }
        if let (Some(outcome), Some(tab)) = (ended, tab) {
            self.settle_run(room, member, &done, &outcome, &tab).await;
        }
    }

    /// One run ended: its last words are the member's post, a failure says why.
    async fn settle_run(
        &self,
        room: &RoomRecord,
        member: &Member,
        seqs: &[u64],
        outcome: &RunOutcome,
        tab: &ControlTab,
    ) {
        let end = |state: &str, error: Option<String>| {
            self.room_end(&room.id, seqs, &member.id, state, error);
            self.bots_changed();
        };
        match outcome.stop_reason.as_str() {
            "aborted" => return end("stopped", None),
            "error" => {
                let why = outcome
                    .error_message
                    .clone()
                    .filter(|why| !why.trim().is_empty());
                return end(
                    "failed",
                    Some(why.unwrap_or_else(|| "Its turn failed.".to_owned())),
                );
            }
            _ => {}
        }
        let words = self.last_words(tab, outcome).await;
        let posted = self.rooms().find(&room.id).is_some_and(|room| {
            room.open_turns(Some(&member.id))
                .any(|(message, turn)| seqs.contains(&message.seq) && turn.posted)
        });
        if posted {
            return end("replied", None);
        }
        if words.is_empty() || quiet_result(&words) {
            return end("passed", None);
        }
        let Some(&seq) = seqs.last() else { return };
        // A stop that came first keeps its word: nothing is posted for a turn that is no longer open.
        if !self.room_asked(&room.id, seq, &member.id) {
            return;
        }
        let id = format!("reply-{}-{seq}-{}", room.id, member.id);
        if let Err(error) = self.member_post(&room.id, member, &words, Some(id), Said::Final(seqs))
        {
            eprintln!(
                "[rooms] {}'s answer was not posted: {}",
                member.name,
                error.message()
            );
        }
    }

    /// The whole of a turn's last words: the outcome carries their start, the chat has them all.
    async fn last_words(&self, tab: &ControlTab, outcome: &RunOutcome) -> String {
        let start = outcome.reply.as_deref().unwrap_or("").trim();
        if start.is_empty() {
            return String::new();
        }
        let whole = self
            .host
            .command(
                &tab.tab_id,
                &json!({ "type": "get_last_assistant_text" }),
                Deadline::Ms(self.tuning.state_timeout_ms),
            )
            .await
            .ok()
            .and_then(|answer| answer.data)
            .and_then(|data| data["text"].as_str().map(str::to_owned));
        // Another turn may have begun: its words are not this one's.
        let words = whole
            .as_deref()
            .map(str::trim)
            .filter(|whole| whole.starts_with(start))
            .unwrap_or(start);
        match words.char_indices().nth(POST_MAX - 1) {
            Some((cut, last)) if cut + last.len_utf8() < words.len() => {
                format!("{}…", &words[..cut])
            }
            _ => words.to_owned(),
        }
    }

    // ---- stop -----------------------------------------------------------------------------------------------------------

    /// Stops the room, or one member of it (`bot`): its open questions end at once, those not handed over yet are never
    /// asked, and the chats at work stop, all together.
    pub(super) async fn room_stop(&self, id: &str, bot: Option<&str>) -> R<()> {
        let Some(room) = self.rooms().find(id).cloned() else {
            return fail("That group is gone.");
        };
        if let Some(bot) = bot
            && !room.members.iter().any(|member| member == bot)
        {
            return fail("That bot is not in the group.");
        }
        self.stop_turns(&room, bot).await;
        Ok(())
    }

    /// Stops what `room` (the record before a change) had open, for a member leaving or the whole group.
    pub(super) async fn stop_turns(&self, room: &RoomRecord, bot: Option<&str>) {
        let open: Vec<(u64, String, bool)> = room
            .open_turns(bot)
            .map(|(message, turn)| (message.seq, turn.bot.clone(), turn.delivered))
            .collect();
        for (seq, bot, _) in &open {
            self.room_end(&room.id, &[*seq], bot, "stopped", None);
        }
        let working: HashSet<&String> = open
            .iter()
            .filter(|(_, _, delivered)| *delivered)
            .map(|(_, bot, _)| bot)
            .collect();
        self.bots_changed();
        let stops = self
            .room_members_of(room)
            .into_iter()
            .filter(|member| working.contains(&member.id))
            .map(|member| async move {
                if let Some(device) = &member.device {
                    let stop = json!({ "action": "roomAskStop", "id": member.id });
                    let _ = self.host.bots_on(device, &stop).await;
                } else if let Some(chat) = self.room_chat(room, &member.id) {
                    self.stop_room_chat(&room.id, &member.id, chat).await;
                }
            });
        futures_util::future::join_all(stops).await;
    }

    /// Stops the member's chat. A question on its way can start its turn after the stop: that turn is stopped as it
    /// begins, unless the room asked the member again meanwhile.
    async fn stop_room_chat(&self, room_id: &str, bot: &str, chat: String) {
        if self.stop_home(&chat).await {
            return;
        }
        let (control, room_id, bot) = (self.clone(), room_id.to_owned(), bot.to_owned());
        tokio::spawn(async move {
            let started = control.host.wait_for(Some(STOP_WATCH_MS), |state| {
                state
                    .tabs
                    .iter()
                    .any(|tab| {
                        tab.device.is_none()
                            && tab.busy
                            && tab.session_path.as_deref() == Some(chat.as_str())
                    })
                    .then_some(())
            });
            if started.await.is_some() && !control.room_waits(&room_id, &bot) {
                control.stop_home(&chat).await;
            }
        });
    }

    fn room_waits(&self, room_id: &str, bot: &str) -> bool {
        self.rooms()
            .find(room_id)
            .is_some_and(|room| room.open_turns(Some(bot)).next().is_some())
    }
}

/// The members `author` hands to, by the budget of the question it answers. A stopped turn hands to nobody.
fn hand_over(
    record: &RoomRecord,
    members: &[Member],
    author: Option<usize>,
    called: &Mentions,
    base: Option<&Base>,
) -> Vec<Member> {
    if base.is_some_and(|base| base.turn.state == "stopped") {
        return Vec::new();
    }
    let budget = Budget {
        hops: base.map_or(0, |base| base.hops + 1),
        max_depth: record.max_handoff_depth,
        handed: base.map_or(0, |base| base.turn.handed),
        max_handoffs: record.max_handoffs_per_turn,
        chain: base.map_or(0, |base| record.chain_asks(base.root)),
    };
    handoffs(members.len(), author, called, budget)
        .into_iter()
        .map(|index| members[index].clone())
        .collect()
}

fn turn_of(member: &Member, at: &str) -> RoomTurn {
    RoomTurn {
        bot: member.id.clone(),
        name: member.name.clone(),
        state: "asked".to_owned(),
        at: at.to_owned(),
        ..RoomTurn::default()
    }
}

/// The mail id of one question: handed over again it is the same mail.
fn ask_id(room: &str, seq: u64, bot: &str) -> String {
    format!("room-{room}-{seq}-{bot}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ended(id: u64, reply: &str) -> RunOutcome {
        RunOutcome {
            id: Some(id),
            stop_reason: "stop".into(),
            error_message: None,
            reply: Some(reply.into()),
        }
    }

    fn tab(extra: Value) -> ControlTab {
        let mut tab = json!({ "tabId": "t", "status": "ready" });
        for (key, value) in extra.as_object().unwrap() {
            tab[key] = value.clone();
        }
        serde_json::from_value(tab).unwrap()
    }

    fn run() -> RoomRun {
        RoomRun {
            before: Some(ended(1, "old")),
            joined: false,
            held: true,
            found: false,
            since: 0.0,
        }
    }

    #[test]
    fn a_question_ends_with_the_first_outcome_after_it() {
        let old = json!({ "id": 1, "stopReason": "stop", "reply": "old" });
        let new = json!({ "id": 2, "stopReason": "stop", "reply": "new" });
        assert_eq!(
            look(&run(), Some(&tab(json!({ "lastRun": old }))), 1e9),
            Look::Wait
        );
        assert_eq!(
            look(&run(), Some(&tab(json!({ "lastRun": new }))), 1.0),
            Look::Ended(ended(2, "new"))
        );
        // A failure that retries by itself, or waits for the network, is not over.
        for going in [
            json!({ "lastRun": new, "awaitingConnection": true }),
            json!({ "lastRun": new, "resuming": true }),
        ] {
            assert_eq!(look(&run(), Some(&tab(going)), 1e9), Look::Wait);
        }
    }

    #[test]
    fn a_question_that_joined_a_turn_waits_for_the_next_when_one_runs() {
        let joined = RoomRun {
            joined: true,
            ..run()
        };
        let new = json!({ "id": 2, "stopReason": "stop", "reply": "new" });
        assert_eq!(
            look(
                &joined,
                Some(&tab(json!({ "lastRun": new, "busy": true }))),
                1.0
            ),
            Look::Next(Some(ended(2, "new")))
        );
        assert_eq!(
            look(&joined, Some(&tab(json!({ "lastRun": new }))), 1.0),
            Look::Ended(ended(2, "new"))
        );
    }

    #[test]
    fn a_question_without_its_run_waits_then_says_so() {
        let found = RoomRun {
            before: None,
            held: false,
            found: true,
            ..run()
        };
        assert_eq!(look(&found, None, 1.0), Look::Wait);
        assert!(matches!(look(&found, None, LOST_MS + 1.0), Look::Lost(_)));
        assert_eq!(look(&found, Some(&tab(json!({}))), 1.0), Look::Wait);
        assert_eq!(
            look(&found, Some(&tab(json!({ "busy": true }))), 1e9),
            Look::Wait
        );
        assert!(matches!(
            look(&found, Some(&tab(json!({}))), LOST_MS + 1.0),
            Look::Lost(_)
        ));
        // Its tab closed, or its agent failed to start.
        assert!(matches!(look(&run(), None, 1.0), Look::Lost(_)));
        assert_eq!(
            look(
                &run(),
                Some(&tab(
                    json!({ "status": "error", "failure": "Sign in again." })
                )),
                1.0
            ),
            Look::Lost("Sign in again.".into())
        );
    }
}
