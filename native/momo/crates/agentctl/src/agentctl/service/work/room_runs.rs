//! How a bot group's question is asked and answered (control-tools.md › Bots, items and rooms › Groups and rooms).
//!
//! A member of this computer answers in a chat of its own for the room (`RoomRecord.threads`): an ordinary chat in the
//! bot's folder beside its home chat, so it has the bot's soul, memory, skills, model and permissions, and the home
//! chat never hears the room (`BotRecord.room_chats`: it never becomes the home chat by itself either). The members a
//! post asks start together. The turn's last words are the member's post (`settle_rooms`), whichever tools it used;
//! after posting the owner's answer with `momo_room`, only a new task starting with @Name is posted. A quiet result
//! (`NO_REPLY`) adds nothing.
//!
//! One member is asked one question at a time, the owner's first, then the oldest (`room_next`, under the room's gate
//! for it): the next goes in once the turn of the one before it is over, so every run answers exactly one question and
//! hands on in that question's chain. Reports that wait for the leader together go in as one (`room_gather`). A question
//! waits in the mail outbox like any mail, and is `delivered`, with the room `seen` up to it, only once its chat took it
//! (`room_hand`, also for the outbox's own passes). A stop withdraws it from there; one that was on its way at that
//! moment is stopped as soon as it arrived.
//!
//! A turn is `asked` until its run ends. The run is known by the tab's last outcome (`ControlTab.last_run`) changing
//! after the question went in, so a relaunch that finds a delivered question without its run waits `LOST_MS` for it to
//! go on. An outstanding mail can reach its original chat again with the same id. No activity, even after a receipt,
//! ends in a visible failure. A paired host's member is asked on its host (`roomAsk`), one question at a time, in a
//! chat of its own for the room there (`threads` names it too), and answers with `momo_room`. Its host says when the
//! turn is over (`room_watch`). A member no computer lists any more ends its questions as failed.
//!
//! A member's post that hands on to nobody goes to the group's leader (`report`): at once, or, posted with `momo_room`
//! during a turn, when that ends, and then only the turn's last post. So the leader hears a turn once, with its result.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::super::AgentControl;
use super::super::fail::{Fail, R, fail};
use super::super::host::{Deadline, SessionPin};
use super::super::text::{NEEDS_ACCOUNT, SIGN_IN, account_error, content_text};
use super::super::types::{Block, Content, ControlTab, RunOutcome, TabStatus};
use super::bots::{WAKING, new_id, session_mail_details};
use super::room_files::member_file_lines;
use super::room_reviews::ReviewState;
use super::room_ui::{RoomUi, turn_messages};
use super::rooms::{GONE, Member, POST_MAX, ask_text, refuse, room_mail};
use crate::agentctl::journal::bots::BotRecord;
use crate::agentctl::journal::mail_outbox::{MailAnswer, OutboxMail};
use crate::agentctl::journal::rooms::{
    MemberFiles, Omission, RoomFile, RoomLayout, RoomMessage, RoomRecord, RoomTurn, TOO_OLD,
};
use crate::agentctl::rules::mail::mail_text;
use crate::agentctl::rules::pickup::says_finished;
use crate::agentctl::rules::rooms::{
    Chain, Mentions, handoffs, leader, mentions_with_cards, reports_to,
};
use crate::agentctl::service::host::for_session;
use crate::aimemory::value::iso;
use crate::routines::room_feeds;
use crate::schedules::engine::{quiet_result, without_no_reply_tail};

const UNPOSTED: &str = "No reply was posted. Ask the bot to resend just the answer.";
pub(super) const QUIET_INSTRUCTION: &str =
    "Never append NO_REPLY to a message. If you have nothing to add, reply with NO_REPLY alone.";

/// A marker after real words is ambiguous. Keep the words out of the room even when
/// the chat transcript also carries them as prose around a card.
pub(super) enum RoomReply {
    Text(String),
    Quiet,
    Withheld(Omission),
}

/// The owner's next question can pass an earlier report. Follow actual delivery order, never
/// post order. Only acceptance of the next question advances this cursor, even after a restart.
pub(super) fn omission_notice(room: &RoomRecord, bot: &str) -> Option<String> {
    let previous = ask_at(room, bot, *room.asked.get(bot)?)?;
    let turn = previous.turn;
    let why = match turn.omission {
        Some(Omission::QuietMarker) => "it mixed text with NO_REPLY",
        Some(Omission::ExplicitPost) => "after an explicit post only a new @Name task can follow",
        Some(Omission::Unavailable) => {
            "the @Name task could not call another available member in that chain"
        }
        Some(Omission::Paired) => "this paired room requires an explicit post",
        Some(Omission::Interrupted) => "Momo could not confirm which turn it belonged to",
        None if turn.error.as_deref() == Some(UNPOSTED) => "Momo could not confirm it was public",
        None => return None,
    };
    let what = if previous.from_owner && !turn.posted {
        "Your previous answer to the owner was not posted"
    } else {
        "Momo kept the final text of your previous answer private"
    };
    Some(format!(
        "\n\n{what} because {why}. If still relevant, send only the missing public part with \
         momo_room post, without NO_REPLY. Keep private notes private. Never repeat a post or the work."
    ))
}

/// How long a question whose run is nowhere (a relaunch, a chat that never came back) waits before it reads failed.
const LOST_MS: f64 = 60_000.0;
/// How long a stop waits for the chat to start the turn it was just handed.
pub(super) const STOP_WATCH_MS: u64 = 15_000;
/// Why a question whose run is nowhere ended.
pub(super) const INTERRUPTED: &str = "Its turn was interrupted.";
/// How often a paired host is asked about a turn that has posted, which is about to end, and at most how seldom one
/// that does not answer.
const POSTED_WATCH_MS: u64 = 1_000;
const WATCH_MAX_MS: u64 = 60_000;
/// The field of a question's mail that names its place (`RoomAsk`).
pub(super) const ASK_FIELD: &str = "roomAsk";

/// The host may have taken this question even when the link or a retried quota receipt refused it.
pub(super) fn uncertain_room_ask(error: &Fail) -> bool {
    error.unanswered()
        || [
            "remote_offline",
            "remote_timeout",
            "rpc_delivery_unknown",
            "quota_duplicate",
        ]
        .iter()
        .any(|code| error.has_code(code))
}

/// One asked turn: the room, the post's `seq` and the bot.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RoomAsk {
    room: String,
    seq: u64,
    bot: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    retry: bool,
}

impl RoomAsk {
    pub(super) fn new(room: &str, seq: u64, turn: &RoomTurn) -> RoomAsk {
        RoomAsk {
            room: room.to_owned(),
            seq,
            bot: turn.bot.clone(),
            retry: turn.owner_retry,
        }
    }

    /// The question `mail` carries, if it is one of a group on this computer.
    pub(super) fn of(mail: &OutboxMail) -> Option<RoomAsk> {
        serde_json::from_value(mail.details.get(ASK_FIELD)?.clone()).ok()
    }

    pub(super) fn matches_destination(&self, room: &str, bot: &str, mail: &str) -> bool {
        self.room == room && self.bot == bot && self.seq > 0 && self.mail_id() == mail
    }

    /// The mail id of the question: handed over again it is the same mail.
    pub(super) fn mail_id(&self) -> String {
        let suffix = if self.retry { "-retry" } else { "" };
        format!("room-{}-{}-{}{suffix}", self.room, self.seq, self.bot)
    }
}

/// A question on its way to its member, or with it, in this launch.
#[derive(Clone, Debug)]
pub struct RoomRun {
    /// The outcome its chat showed before: another one is this question's.
    before: Option<RunOutcome>,
    /// It was sent to a tab at least once; until then it only waits in the outbox.
    sent: bool,
    /// A tab held the chat since.
    held: bool,
    /// Its paired host is asked about it (`room_watch`).
    watched: bool,
    since: f64,
}

type Prepared = (String, momo_remote::remote::attachments::Packed);
type Gate = Arc<tokio::sync::Mutex<()>>;

#[derive(Default)]
pub struct RoomRuns {
    runs: HashMap<RoomAsk, RoomRun>,
    /// One question at a time enters a member's chat of a room, in order: two quick posts never make two chats, and a
    /// question after a stop waits until the stopped one is over.
    gates: HashMap<(String, String), Gate>,
    /// At most one outbox wake per question waiting for its member's gate.
    waiting_for_gate: HashSet<RoomAsk>,
    /// Concurrent retries of one owner's post wait for the same upload move to finish.
    posts: HashMap<(String, String), Gate>,
    settling: bool,
    again: bool,
}

#[cfg(test)]
impl RoomRuns {
    pub(super) fn knows(&self, mail: &str) -> bool {
        self.runs.keys().any(|ask| ask.mail_id() == mail)
    }
}

/// What a look at a member's chat says of one question.
#[derive(Debug, PartialEq)]
enum Look {
    Wait,
    Ended(RunOutcome),
    Lost(String),
}

/// A backend can finish one step while the same chat is already working on
/// the next. Never turn its tool preamble into the answer or advance the queue.
pub(super) fn pending_step(tab: &ControlTab) -> bool {
    tab.busy
        && tab.last_run.as_ref().is_some_and(|last| {
            last.stop_reason == "toolUse"
                || last.stop_reason == "stop"
                    && last.reply.as_deref().is_none_or(|s| s.trim().is_empty())
        })
}

/// A turn that is not over: it goes on by itself.
pub(super) fn goes_on(tab: &ControlTab) -> bool {
    tab.resuming || tab.scheduled_retry.is_some() || tab.awaiting_connection
}

fn look(run: &RoomRun, tab: Option<&ControlTab>, now: f64) -> Look {
    let late = now - run.since > LOST_MS;
    let interrupted = || Look::Lost(INTERRUPTED.to_owned());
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
    if goes_on(tab) || pending_step(tab) {
        return Look::Wait;
    }
    if run.sent
        && let Some(outcome) = tab
            .last_run
            .as_ref()
            .filter(|now| run.before.as_ref() != Some(*now))
    {
        return Look::Ended(outcome.clone());
    }
    if tab.cut_off.is_some() || (!tab.busy && late) {
        return interrupted();
    }
    Look::Wait
}

/// What a member's post is in reply to.
#[derive(Clone)]
struct Base {
    seq: u64,
    hops: u32,
    root: u64,
    from_owner: bool,
    turn: RoomTurn,
}

fn base_of(message: &RoomMessage, turn: &RoomTurn) -> Base {
    Base {
        seq: message.seq,
        hops: message.hops,
        root: message.root,
        from_owner: message.author == "owner",
        turn: turn.clone(),
    }
}

/// The question of `bot` on the post `seq`.
fn ask_at(room: &RoomRecord, bot: &str, seq: u64) -> Option<Base> {
    let message = room.messages.iter().find(|message| message.seq == seq)?;
    let turn = message.turns.iter().find(|turn| turn.bot == bot)?;
    Some(base_of(message, turn))
}

/// The post whose question to `bot` went out as the mail `mail`.
pub(super) fn asked_by(room: &RoomRecord, bot: &str, mail: &str) -> Option<u64> {
    let mut asks = room.messages.iter().filter_map(|message| {
        let turn = message.turns.iter().find(|turn| turn.bot == bot)?;
        Some(RoomAsk::new(&room.id, message.seq, turn))
    });
    asks.find(|ask| ask.mail_id() == mail).map(|ask| ask.seq)
}

/// The question that reached `bot` last, whatever became of it: the newest one in a room from before `asked` was kept.
fn last_ask(room: &RoomRecord, bot: &str) -> Option<Base> {
    let last = room.asked.get(bot).and_then(|seq| ask_at(room, bot, *seq));
    let last = last.filter(|base| base.turn.delivered);
    if last.is_some() {
        return last;
    }
    room.messages.iter().rev().find_map(|message| {
        let mut turns = message.turns.iter();
        let turn = turns.find(|turn| turn.bot == bot && turn.delivered)?;
        Some(base_of(message, turn))
    })
}

#[derive(Default)]
pub(super) struct MemberPost {
    pub packed: Option<momo_remote::remote::attachments::Packed>,
    pub id: Option<String>,
    pub ui: RoomUi,
    pub files: Option<MemberFiles>,
}

/// Where a member's post comes from, and which of its questions it ends.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Said {
    /// Its home chat or another chat of its own: no question of the room's.
    Unasked,
    /// A chat that speaks for a group (this room's asks go to another one of its chats), or a home chat answering a
    /// paired device's group: the post is kept, but it asks nobody. Else two rooms would start each other a new chain
    /// without end.
    Elsewhere,
    /// `momo_room` in its room chat, while its turn runs: the turn ends by itself.
    During,
    /// A paired host's member, in its turn for the question on the post `seq`: the host says when that ends.
    Answer(u64),
    /// The same of a host that does not say which question: the oldest open one that reached it, which ends.
    Remote,
    /// The last words of the turn that answered the post `seq`.
    Final(u64),
}

impl AgentControl {
    /// The chat of `room` that `bot` answers in, as it is named now, on whichever computer the bot is. None when it has
    /// none, also when the owner made that chat the bot's home chat: a home chat is never asked, read or stopped for a
    /// room.
    pub(super) fn room_chat(&self, room: &RoomRecord, bot: &str) -> Option<String> {
        let thread = room.threads.get(bot)?;
        let local = self.bots().find(bot).cloned();
        if let Some(bot) = local {
            return bot.room_chat(thread);
        }
        let (_, row) = self.across().copies.bot(bot)?;
        let now = row["sessionAliases"][thread].as_str().unwrap_or(thread);
        (row["home"] != now).then(|| now.to_owned())
    }

    /// `chat` as it is named now while `bot`, one of this computer's, still has it as a chat for a room. None once it is
    /// gone (deleted, or given up before its provider named it) or the home chat.
    pub(super) fn kept_room_chat(&self, bot: &BotRecord, chat: &str) -> Option<String> {
        let chat = bot.room_chat(chat)?;
        let gone = !bot.has_session(&chat)
            || self.host.state().deleted_at_path(&chat, None).is_some()
            || crate::sessions::deleted::has(&chat, None)
            || (crate::schedules::rules::native_session_id(&chat)
                && self.chat_tab(&chat).is_none()
                && self
                    .bots()
                    .profile()
                    .and_then(|profile| super::bot_home::stored_native(profile, bot, &chat))
                    .is_none());
        (!gone).then_some(chat)
    }

    /// A chat of `bot` made now for a room and, where nothing names it yet, the handle that opens it.
    pub(super) async fn new_room_chat(&self, bot: &BotRecord) -> R<(String, Option<Value>)> {
        let made = self.open_room_chat(&bot.id).await?;
        let Some(chat) = made["path"].as_str().map(str::to_owned) else {
            return fail(format!("{} could not open a chat.", bot.name));
        };
        let handle = Some(made["resumeHandle"].clone()).filter(|handle| !handle.is_null());
        Ok((chat, handle))
    }

    /// Wait only for the same post. Prune gates with no holder or waiter on each lookup.
    pub(super) fn room_post_gate(&self, room_id: &str, id: &str) -> Gate {
        let mut mem = self.mem();
        let posts = &mut mem.room_runs.posts;
        posts.retain(|_, gate| Arc::strong_count(gate) > 1);
        posts
            .entry((room_id.to_owned(), id.to_owned()))
            .or_default()
            .clone()
    }

    /// Posts once and asks each member in its own task. False on a concurrent retry.
    pub(super) fn room_ask(
        &self,
        original: &RoomRecord,
        mut message: RoomMessage,
        asked: Vec<Member>,
    ) -> R<bool> {
        let room_id = &original.id;
        self.room_writable(room_id)?;
        message.turns = asked
            .iter()
            .map(|member| turn_of(member, &message.at))
            .collect();
        let inserted = {
            let mut rooms = self.rooms();
            if message.member_files.is_some()
                && !rooms.find(room_id).is_some_and(|room| {
                    room.id == *room_id
                        && room.created_at == original.created_at
                        && room.members == original.members
                        && room.reply_mode == original.reply_mode
                })
            {
                return fail("The group changed before posting the folders.");
            }
            let Some(inserted) = rooms.post_once(room_id, message) else {
                return fail("That group is gone.");
            };
            inserted
        };
        if inserted {
            self.room_ask_all(room_id, &asked);
        }
        Ok(inserted)
    }

    pub(super) fn room_ask_all(&self, room_id: &str, asked: &[Member]) {
        for member in asked {
            self.room_pump(room_id, &member.id, None);
        }
    }

    pub(super) fn room_gate(&self, room_id: &str, bot: &str) -> Gate {
        let key = (room_id.to_owned(), bot.to_owned());
        let mut mem = self.mem();
        mem.room_runs.gates.entry(key).or_default().clone()
    }

    /// Asks `bot` what still waits for it in the room, in a task of its own.
    fn room_pump(&self, room_id: &str, bot: &str, prepared: Option<Prepared>) {
        let (control, room_id, bot) = (self.clone(), room_id.to_owned(), bot.to_owned());
        tokio::spawn(async move { control.room_next(&room_id, &bot, prepared).await });
    }

    /// Hands `bot` its next question once nothing of the room is with it. One that cannot be asked ends with why, and
    /// the next is tried.
    async fn room_next(&self, room_id: &str, bot: &str, mut prepared: Option<Prepared>) {
        let gate = self.room_gate(room_id, bot);
        let _entry = gate.lock().await;
        while let Some((ask, member)) = self.room_waiting(room_id, bot) {
            if self.host.port().is_closed() {
                return;
            }
            if self
                .room_turn(&ask)
                .is_some_and(|turn| turn.restored && !turn.recent(self.now()))
            {
                self.room_end(&ask, "failed", Some(TOO_OLD.to_owned()));
                self.bots_changed();
                continue;
            }
            if self.review_dropped(&ask) {
                continue;
            }
            let asked = match (
                self.asked_admitted(room_id, ask.seq, &member).await,
                &member.device,
            ) {
                (Err(refused), _) => Err(refused),
                (Ok(()), Some(device)) => {
                    self.ask_remote(&ask, &member, device, prepared.take())
                        .await
                }
                (Ok(()), None) => self.ask_chat(&ask, &member).await,
            };
            let went = match asked {
                Ok(went) => went,
                Err(error) => {
                    if error.has_code(super::room_files::WAIT_FOR_ROSTER)
                        && self
                            .room_turn(&ask)
                            .is_some_and(|turn| turn.recent(self.now()))
                    {
                        return;
                    }
                    // Retiring the service fails outstanding RPCs. Leave the journal for the next one.
                    if self.host.port().is_closed() || error.has_code("port_closed") {
                        return;
                    }
                    let why = error.message().to_string();
                    // Its answer came all the same.
                    if self.room_turn(&ask).is_some_and(|turn| turn.posted) {
                        self.room_end(&ask, "replied", None);
                    } else if member.device.is_none()
                        && (error.has_code("needs_account")
                            || account_error(&why)
                            || error.has_code("tab_closed"))
                    {
                        // No hand-off: retain the oldest question in the room. A later activity pass
                        // checks again. Do not pump the queue from here or wake the Home.
                        self.room_blocked(
                            &ask,
                            if error.has_code("tab_closed") {
                                "[tab_closed] Waiting to reopen the conversation."
                            } else if error.has_code("needs_auth") {
                                SIGN_IN
                            } else {
                                NEEDS_ACCOUNT
                            },
                        );
                        return;
                    } else {
                        self.room_end(&ask, "failed", Some(why));
                    }
                    true
                }
            };
            self.bots_changed();
            if !went {
                return;
            }
        }
    }

    /// Drops the question `ask` when it brings a member's question that must not go to the leader now: one that is over
    /// ends, one whose computer cannot say is taken back until that is heard again.
    fn review_dropped(&self, ask: &RoomAsk) -> bool {
        match self.review_state(&ask.room, ask.seq) {
            ReviewState::Open => return false,
            ReviewState::Over => self.room_end(ask, "stopped", None),
            ReviewState::Unheard => {
                self.rooms()
                    .change(&ask.room, |room| room.take_back_review(ask.seq));
                self.room_forget(ask);
            }
        }
        self.bots_changed();
        true
    }

    /// The question `bot` is asked next (`RoomRecord::next_turn`). None while another one is with the bot, on whichever
    /// computer, or on its way: an owner's post goes ahead of what waits, never into a turn at work.
    fn room_waiting(&self, room_id: &str, bot: &str) -> Option<(RoomAsk, Member)> {
        let room = self.rooms().find(room_id).cloned()?;
        let member = self
            .room_members_of(&room)
            .into_iter()
            .find(|member| member.id == bot)?;
        // A report joins its post when the turn that wrote it ends, so the one at work may be on a newer post.
        if room
            .open_turns(Some(bot))
            .any(|(_, turn)| turn.with_member())
        {
            return None;
        }
        let (message, turn) = room.next_turn(bot)?;
        // Only an open question's: one that ended, or whose post the room keeps no more, holds nothing back.
        let on_its_way = {
            let mem = self.mem();
            let mut open = room.open_turns(Some(bot));
            open.any(|(message, turn)| {
                let ask = RoomAsk::new(room_id, message.seq, turn);
                mem.room_runs.runs.contains_key(&ask)
            })
        };
        (!on_its_way).then(|| (RoomAsk::new(room_id, message.seq, turn), member))
    }

    /// A fast tool call can arrive before the mail acknowledgement. Never
    /// attribute a turn to a question still waiting to be sent.
    pub(super) fn active_question(&self, room: &RoomRecord, bot: &str) -> Option<u64> {
        let mem = self.mem();
        room.open_turns(Some(bot)).find_map(|(post, turn)| {
            (turn.delivered
                || mem
                    .room_runs
                    .runs
                    .get(&RoomAsk::new(&room.id, post.seq, turn))
                    .is_some_and(|run| run.sent))
            .then_some(post.seq)
        })
    }

    /// The open question of `bot` that is with it or on its way, else the one it is asked next.
    pub(super) fn room_current(&self, room: &RoomRecord, bot: &str) -> Option<(RoomAsk, bool)> {
        let open: Vec<(RoomAsk, bool)> = room
            .open_turns(Some(bot))
            .map(|(message, turn)| {
                (
                    RoomAsk::new(&room.id, message.seq, turn),
                    turn.with_member(),
                )
            })
            .collect();
        let mem = self.mem();
        let on_its_way = |ask: &RoomAsk| mem.room_runs.runs.contains_key(ask);
        let with_it = open.iter().find(|(_, delivered)| *delivered);
        let with_it = with_it.or_else(|| open.iter().find(|(ask, _)| on_its_way(ask)));
        with_it.cloned().or_else(|| {
            let (message, turn) = room.next_turn(bot)?;
            Some((RoomAsk::new(&room.id, message.seq, turn), false))
        })
    }

    /// Whether a post of the owner's waits for `chat`, a member's chat for a room: what else waits there lets it go first.
    pub(crate) fn owner_waits_in(&self, chat: &str) -> bool {
        let rooms: Vec<RoomRecord> = self.rooms().all().to_vec();
        rooms.iter().any(|room| {
            room.threads.keys().any(|bot| {
                // The turn before it may have ended in the lane and not in the room yet: any waiting post counts.
                room.open_turns(Some(bot)).any(|(message, turn)| {
                    message.author == "owner"
                        && !turn.with_member()
                        && !turn.awaiting_receipt
                        && turn.error.is_none()
                }) && self.room_chat(room, bot).as_deref() == Some(chat)
            })
        })
    }

    /// Lets the question `ask`, when it is a report, bring the reports waiting behind it: the leader reads them in one
    /// turn. One that may not be asked waits for its own question, which says why.
    async fn room_gather(&self, ask: &RoomAsk, member: &Member) {
        let waiting = self
            .rooms()
            .find(&ask.room)
            .map(|room| room.reports_with(&ask.bot, ask.seq))
            .unwrap_or_default();
        let mut along = Vec::new();
        for seq in waiting {
            let report = RoomAsk {
                seq,
                retry: false,
                ..ask.clone()
            };
            // One from before a relaunch that is too old ends with its own word.
            let current = self
                .room_turn(&report)
                .is_some_and(|turn| !turn.restored || turn.recent(self.now()));
            if current && self.asked_admitted(&ask.room, seq, member).await.is_ok() {
                along.push(seq);
            }
        }
        let changes = self.rooms().find(&ask.room).is_some_and(|room| {
            !along.is_empty() || room.carried(&ask.bot, ask.seq).next().is_some()
        });
        if changes {
            self.rooms()
                .change(&ask.room, |room| room.carry(&ask.bot, ask.seq, &along));
        }
    }

    fn room_base(&self, ask: &RoomAsk) -> Option<Base> {
        ask_at(self.rooms().find(&ask.room)?, &ask.bot, ask.seq)
            .filter(|base| base.turn.owner_retry == ask.retry)
    }

    /// The asked turn as the room keeps it now.
    pub(super) fn room_turn(&self, ask: &RoomAsk) -> Option<RoomTurn> {
        self.room_base(ask).map(|base| base.turn)
    }

    /// Record the attempt before crossing a process boundary. Stop or a post that arrived first wins.
    fn room_attempt(&self, ask: &RoomAsk, change: impl FnOnce(&mut RoomTurn)) -> bool {
        let mut changed = false;
        self.rooms().change(&ask.room, |room| {
            let turn = room
                .messages
                .iter_mut()
                .find(|post| post.seq == ask.seq)
                .and_then(|post| post.turns.iter_mut().find(|turn| turn.bot == ask.bot));
            if let Some(turn) =
                turn.filter(|turn| turn.open() && !turn.posted && turn.owner_retry == ask.retry)
            {
                change(turn);
                changed = true;
            }
        });
        changed
    }

    fn room_blocked(&self, ask: &RoomAsk, why: &str) {
        if self.room_turn(ask).is_some_and(|turn| {
            turn.open()
                && !turn.delivered
                && !turn.awaiting_receipt
                && turn.error.as_deref() != Some(why)
        }) && self.room_attempt(ask, |turn| turn.error = Some(why.into()))
        {
            self.bots_changed();
        }
    }

    /// Its member took the question: the turn is `delivered` and the member has seen the room up to it. False when the
    /// turn was stopped meanwhile (or its group deleted), so what it started must stop too.
    fn room_accepted(&self, ask: &RoomAsk) -> bool {
        let mut wanted = false;
        self.rooms().change(&ask.room, |record| {
            let turn = record
                .messages
                .iter_mut()
                .filter(|message| message.seq == ask.seq)
                .flat_map(|message| message.turns.iter_mut())
                .find(|turn| {
                    turn.bot == ask.bot && turn.owner_retry == ask.retry && turn.state != "stopped"
                });
            if let Some(turn) = turn {
                turn.delivered = true;
                // A late receipt must not erase the reason a completed turn failed.
                let current = turn.open();
                if current {
                    turn.error = None;
                }
                turn.awaiting_receipt = false;
                turn.restored = false;
                wanted = true;
                let last = record.carried(&ask.bot, ask.seq).next_back();
                let shown = last.map_or(ask.seq, |post| post.seq.max(ask.seq));
                let seen = record.seen.entry(ask.bot.clone()).or_default();
                *seen = shown.max(*seen);
                // A late receipt of a turn that ended is not the last question once the next one went in.
                let passed = record
                    .open_turns(Some(&ask.bot))
                    .any(|(message, turn)| message.seq != ask.seq && turn.delivered);
                if current && !passed {
                    record.asked.insert(ask.bot.clone(), ask.seq);
                }
            }
        });
        wanted
    }

    /// Ends one asked turn: nothing of its question waits any more, and the member's next one can go. What the turn
    /// posted last goes to the leader now, unless it was stopped.
    fn room_end(&self, ask: &RoomAsk, state: &str, error: Option<String>) {
        self.room_end_with_notice(ask, state, error, None);
    }

    fn room_end_with_notice(
        &self,
        ask: &RoomAsk,
        state: &str,
        error: Option<String>,
        omission: Option<Omission>,
    ) {
        let error = error.map(|why| {
            if why.contains("[needs_auth]") {
                SIGN_IN.into()
            } else if account_error(&why) {
                NEEDS_ACCOUNT.into()
            } else {
                why
            }
        });
        let room = self.rooms().find(&ask.room).cloned();
        let members = room.map_or_else(Vec::new, |room| self.room_members_of(&room));
        let at = iso(self.now().max(0.0) as u64);
        let mut lead = None;
        self.rooms().change(&ask.room, |record| {
            let (mut posted, mut ended, mut reached) = (false, false, false);
            for turn in record
                .messages
                .iter_mut()
                .filter(|message| message.seq == ask.seq)
                .flat_map(|message| message.turns.iter_mut())
                .filter(|turn| turn.bot == ask.bot && turn.owner_retry == ask.retry && turn.open())
            {
                state.clone_into(&mut turn.state);
                turn.error.clone_from(&error);
                turn.omission = omission;
                turn.awaiting_receipt = false;
                turn.clear_pending_ui();
                posted |= turn.posted;
                ended = true;
                reached |= turn.delivered || turn.posted;
            }
            if ended {
                // A tool post can finish the turn before its receipt is back. A late
                // receipt must never make this the last delivery a second time.
                if reached {
                    record.asked.insert(ask.bot.clone(), ask.seq);
                }
                record.end_carried(&ask.bot, ask.seq, state, reached);
            }
            if posted {
                lead = report_turn(record, &members, ask, &at);
            }
        });
        self.room_forget(ask);
        self.room_ask_all(&ask.room, lead.as_slice());
    }

    /// Drops what this launch kept of a question that ended, its mail included, and the live text once none is left.
    fn room_forget(&self, ask: &RoomAsk) {
        if let Some(outbox) = self.host.outbox() {
            outbox.discard(&ask.mail_id());
        }
        let left = {
            let runs = &mut self.mem().room_runs.runs;
            runs.remove(ask);
            runs.keys()
                .any(|run| run.room == ask.room && run.bot == ask.bot)
        };
        if !left {
            room_feeds::release(Some(&ask.room), Some(&ask.bot));
        }
        let waits = self
            .rooms()
            .find(&ask.room)
            .is_some_and(|room| room.open_turns(Some(&ask.bot)).next().is_some());
        if waits {
            self.room_pump(&ask.room, &ask.bot, None);
        }
    }

    /// Forgets the question `ask` unless it is open. Asked after its run was noted: a stop that came between its look at
    /// the turn and that note found nothing to forget. Whether it is open.
    pub(super) fn room_still(&self, ask: &RoomAsk) -> bool {
        let open = self.room_turn(ask).is_some_and(|turn| turn.open());
        if !open {
            self.room_forget(ask);
        }
        open
    }

    /// Forgets the runs of questions that are over, or whose posts the room keeps no more: nothing ends those.
    fn room_sweep(&self) {
        let runs: Vec<RoomAsk> = self.mem().room_runs.runs.keys().cloned().collect();
        for ask in runs {
            self.room_still(&ask);
        }
    }

    /// A paired host's bot is asked on its host (`roomAsk`), which hands the same words to the bot's chat for the room
    /// there: `chat`, the one it named before, or one it makes and names in its answer. `whole` says that the words show
    /// the room from its start. When they do not and the host must make a chat, it asks for the start (`fromStart`)
    /// instead of taking them. A host from before those chats reads neither and asks the home chat. The room is `seen`
    /// only once the host said it took them: what a refused question told is told with the next.
    async fn ask_remote(
        &self,
        ask: &RoomAsk,
        bot: &Member,
        device: &str,
        prepared: Option<Prepared>,
    ) -> R<bool> {
        let Some(turn) = self.room_turn(ask).filter(RoomTurn::open) else {
            return Ok(true);
        };
        let host = self
            .across()
            .copies
            .host(device)
            .map(|copy| (copy.online, copy.name.clone()));
        let (online, host) = host.unwrap_or_else(|| (false, device.to_owned()));
        if !online {
            if turn.recent(self.now()) && (!turn.offline || self.room_moved_from(&ask.room, device))
            {
                // A restored copy starts offline. bots_remote pumps it again when the link is back.
                return Ok(false);
            }
            return fail(format!("{host} is offline: {} was not asked.", bot.name));
        }
        if !turn.awaiting_receipt {
            self.room_gather(ask, bot).await;
        }
        let Some(room) = self.rooms().find(&ask.room).cloned() else {
            return Ok(true);
        };
        let folders = self
            .question_folders(&room, ask.seq, ask, bot, device, prepared)
            .await?;
        let files: Vec<RoomFile> = room
            .question_files(ask.seq, &bot.id)
            .into_iter()
            .cloned()
            .collect();
        let wanted = || self.room_turn(ask).is_some_and(|turn| turn.open());
        let sent = self.send_room_files(device, &host, &bot.id, &files, wanted);
        // Stopped while they were on their way: nothing was asked.
        let landed = match sent.await {
            Ok(Some(paths)) => paths,
            Ok(None) => return Ok(true),
            Err(error)
                if uncertain_room_ask(&error) && !turn.retried && turn.recent(self.now()) =>
            {
                self.room_attempt(ask, |turn| turn.retried = true);
                return Ok(false);
            }
            Err(error) => return Err(error),
        };
        let place = |file: &RoomFile| {
            let at = files.iter().position(|sent| sent == file)?;
            landed.get(at).cloned()
        };
        let question = |room: &RoomRecord| -> R<Value> {
            let members = self.room_members_of(room);
            let Some(prompt) = ask_text(room, ask.seq, bot, &members, &place) else {
                return fail("Its question is no longer kept.");
            };
            let mut question = json!({
                "action": "roomAsk",
                "collectPosts": true,
                "id": bot.id,
                "room": room.id,
                "roomName": room.name,
                "roomCreatedAt": room.created_at,
                "roomSeq": ask.seq,
                "mailId": ask.mail_id(),
                "text": prompt.text,
                "roomRoster": prompt.roster,
                "chat": room.threads.get(&bot.id),
                "whole": !room.seen.contains_key(&bot.id),
            });
            if let Some(id) = &turn.followup {
                question["followupId"] = json!(id);
            }
            if let Some(marker) = &folders {
                // A legacy host checks every element of files as an upload path.
                // It must refuse this question even if it ignores the new fields.
                question["files"] = json!([null]);
                question["groupFolders"] = marker.clone();
                question["uploadedFiles"] = json!(landed);
            } else if !landed.is_empty() {
                question["files"] = json!(landed);
            }
            Ok(question)
        };
        let first = question(&room)?;
        // The quota receipt is not replayable. A crash or lost answer here must probe this mail id first.
        if !self.room_attempt(ask, |turn| turn.awaiting_receipt = true) {
            return Ok(true);
        }
        // Its answer can be here before the host's word that it took the question.
        self.room_sending(ask, None);
        let mut answer = self.host.bots_on(device, &first).await;
        if answer.as_ref().is_ok_and(|told| told["fromStart"] == true) && wanted() {
            let anew = self
                .rooms()
                .change(&room.id, |record| {
                    record.threads.remove(&bot.id);
                    record.seen.remove(&bot.id);
                })
                .cloned();
            if let Some(room) = anew {
                answer = self.host.bots_on(device, &question(&room)?).await;
            }
        }
        if self.host.port().is_closed() {
            return Ok(false);
        }
        if answer.as_ref().is_err_and(uncertain_room_ask) && wanted() {
            self.room_watched(ask, device);
            return Ok(true);
        }
        // A roster refusal precedes acceptance. Release only this send under
        // the room gate. The next pass rechecks the original route and files.
        // A lost reply above must instead be watched under the same mail id.
        if folders.is_some()
            && answer
                .as_ref()
                .is_err_and(|error| error.has_code(super::room_files::WAIT_FOR_ROSTER))
            && wanted()
        {
            if self.room_attempt(ask, |turn| turn.awaiting_receipt = false) {
                self.mem().room_runs.runs.remove(ask);
            } else {
                self.room_watched(ask, device);
            }
        }
        let taken = answer.and_then(|answer| {
            if let Some(why) = answer["refused"].as_str() {
                return fail(why);
            }
            if let Some(chat) = answer["chat"].as_str() {
                self.room_chat_told(&room, &bot.id, chat);
            }
            Ok(())
        });
        let wanted = match &taken {
            Ok(()) => self.room_accepted(ask),
            Err(_) => self.room_turn(ask).is_some_and(|turn| turn.open()),
        };
        if !wanted
            && self
                .room_turn(ask)
                .is_none_or(|turn| turn.state == "stopped")
        {
            self.stop_remote(device, ask).await;
            self.room_still(ask);
        } else if taken.is_ok() {
            self.room_watched(ask, device);
        }
        taken.map(|()| true)
    }

    /// The chat `bot`'s host asked it in for `room`.
    fn room_chat_told(&self, room: &RoomRecord, bot: &str, chat: &str) {
        if room.threads.get(bot).is_some_and(|known| known == chat) {
            return;
        }
        self.rooms().change(&room.id, |record| {
            // It may have left meanwhile.
            if record.members.iter().any(|member| member == bot) {
                record.threads.insert(bot.to_owned(), chat.to_owned());
            }
        });
    }

    /// Watches the question `ask`, which is with paired host `device`, until it ends. One watch at a time.
    fn room_watched(&self, ask: &RoomAsk, device: &str) {
        if !self
            .room_turn(ask)
            .is_some_and(|turn| turn.open() && (turn.with_member() || turn.awaiting_receipt))
        {
            return;
        }
        {
            let now = self.now();
            let mut mem = self.mem();
            let run = mem
                .room_runs
                .runs
                .entry(ask.clone())
                .or_insert_with(|| RoomRun {
                    sent: true,
                    ..waiting_run(now)
                });
            if std::mem::replace(&mut run.watched, true) {
                return;
            }
        }
        if !self.room_still(ask) {
            return;
        }
        let service = Arc::downgrade(&self.0);
        let (ask, device) = (ask.clone(), device.to_owned());
        tokio::spawn(async move {
            let Some(every) = service
                .upgrade()
                .map(|service| service.tuning.room_watch_ms)
            else {
                return;
            };
            let mut wait = every;
            let mut silent = None;
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(wait)).await;
                let Some(control) = service.upgrade().map(AgentControl) else {
                    return;
                };
                if control.host.port().is_closed() {
                    return;
                }
                let Some(turn) = control.room_turn(&ask).filter(RoomTurn::open) else {
                    return;
                };
                let mut online = control
                    .across()
                    .copies
                    .host(&device)
                    .is_some_and(|copy| copy.online);
                if online {
                    match control.room_watch(&ask, &device).await {
                        Ok(Some(owes)) => {
                            silent = None;
                            wait = if owes {
                                every
                            } else {
                                every.min(POSTED_WATCH_MS)
                            };
                            continue;
                        }
                        Ok(None) => return,
                        Err(error) if error.has_code("remote_offline") => online = false,
                        Err(_) => wait = (wait * 2).min(WATCH_MAX_MS),
                    }
                }
                if !online {
                    silent = None;
                    wait = every;
                }
                if control.host.port().is_closed() {
                    return;
                }
                let now = control.now();
                let quiet = if online {
                    now - *silent.get_or_insert(now)
                } else {
                    0.0
                };
                if !turn.recent(now) || quiet >= LOST_MS {
                    if control.room_turn(&ask).is_some_and(|turn| turn.posted) {
                        control.room_end(&ask, "replied", None);
                    } else {
                        control.room_end(
                            &ask,
                            "failed",
                            Some(
                                "The paired computer did not confirm this turn. Ask again.".into(),
                            ),
                        );
                    }
                    control.bots_changed();
                    return;
                }
            }
        });
    }

    /// Asks `device` whether its bot's turn for the question is over (`roomAskState`) and ends the turn here as it ended
    /// there: a bot that posted `replied`, one that had nothing to add `passed`, and the next question goes in. While it
    /// runs: whether it still owes its post. None ends this watcher, an error backs it off.
    async fn room_watch(&self, ask: &RoomAsk, device: &str) -> R<Option<bool>> {
        let mut state = json!({
            "action": "roomAskState",
            "id": ask.bot,
            "room": ask.room,
            "mailId": ask.mail_id(),
        });
        {
            let rooms = self.rooms();
            let Some(room) = rooms.find(&ask.room) else {
                return Ok(None);
            };
            let received: Vec<_> = room
                .messages
                .iter()
                .filter(|post| post.relay.is_none() && post.seq > ask.seq && post.author == ask.bot)
                .map(|post| &post.id)
                .collect();
            if !received.is_empty() {
                state["received"] = json!(received);
            }
        }
        // An unsent one-way question needs fresh evidence on each wake.
        let pending = self
            .rooms()
            .find(&ask.room)
            .filter(|room| {
                room.messages
                    .iter()
                    .any(|post| post.seq == ask.seq && post.member_files.is_some())
            })
            .cloned();
        if let Some(room) = pending {
            match self.folder_route(&room, ask.seq, ask, device) {
                Ok(route) => state["folderRoute"] = route,
                Err(_) => state["observeOnly"] = json!(true),
            }
        }
        // Continue observing a running leader, but a closed or unconfirmed item review cannot wake it.
        if !self.room_may_resume(ask) {
            state["observeOnly"] = json!(true);
        }
        let answer = self.host.bots_on(device, &state).await?;
        if self.host.port().is_closed() {
            return Ok(None);
        }
        let Some(turn) = self.room_turn(ask).filter(RoomTurn::open) else {
            return Ok(None);
        };
        let Some(over) = answer["over"].as_bool() else {
            return fail("The host did not report a turn.");
        };
        if over && answer["missing"] == true {
            // Only an explicit negative receipt permits another send. The new attempt keeps the mail id.
            if !turn.delivered
                && !turn.posted
                && !turn.retried
                && turn.recent(self.now())
                && self.room_attempt(ask, |turn| {
                    turn.awaiting_receipt = false;
                    turn.restored = false;
                    turn.retried = true;
                })
            {
                self.room_forget(ask);
                return Ok(None);
            } else if turn.posted {
                self.room_end(ask, "replied", None);
            } else {
                self.room_end(ask, "failed", Some(INTERRUPTED.to_owned()));
            }
            self.bots_changed();
            return Ok(None);
        }
        let accepted =
            !over || turn.posted || answer["state"] == "passed" || answer["chat"].is_string();
        if accepted && (!turn.delivered || turn.awaiting_receipt) {
            if let Some(chat) = answer["chat"].as_str() {
                let room = self.rooms().find(&ask.room).cloned();
                if let Some(room) = room {
                    self.room_chat_told(&room, &ask.bot, chat);
                }
            }
            if !self.room_accepted(ask) {
                self.stop_remote(device, ask).await;
                return Ok(None);
            }
            self.bots_changed();
        }
        // The notification and this response can arrive in either order. Use the original post id and
        // bind the author and the question to this authenticated request, never to fields in the reply.
        for post in answer["posts"].as_array().into_iter().flatten() {
            if !self.room_turn(ask).is_some_and(|turn| turn.open()) {
                return Ok(None);
            }
            if post["id"].as_str().is_none_or(str::is_empty) {
                return fail("The host did not identify its post.");
            }
            self.receive_member_post(&json!({
                "device":device, "room":ask.room, "bot":ask.bot, "mailId":ask.mail_id(),
                "id":post["id"], "text":post["text"],
                "uiMessages":post["uiMessages"], "uiOffsets":post["uiOffsets"], "roomPictures":post["roomPictures"],
            }),post["directUi"]==true)
            .await?;
        }
        let Some(turn) = self.room_turn(ask).filter(RoomTurn::open) else {
            return Ok(None);
        };
        if !over {
            let why = answer["error"]
                .as_str()
                .filter(|why| account_error(why))
                .map(|why| {
                    if why.contains("[needs_auth]") {
                        SIGN_IN
                    } else {
                        NEEDS_ACCOUNT
                    }
                });
            if why != turn.error.as_deref()
                && self.room_attempt(ask, |turn| turn.error = why.map(str::to_owned))
            {
                self.bots_changed();
            }
            return Ok(Some(!turn.posted));
        }
        // The final replay also covers a card-only turn and later updates to a post already received.
        let unposted = answer["unposted"] == true;
        let final_text = answer["followupText"]
            .as_str()
            .filter(|_| turn.followup.is_some() && !turn.posted);
        if answer["state"] == "passed"
            && (unposted || answer["uiMessages"].is_array() || final_text.is_some())
        {
            let room = self.rooms().find(&ask.room).cloned();
            if let Some(room) = room
                && let Some(member) = self
                    .room_members_of(&room)
                    .into_iter()
                    .find(|member| member.id == ask.bot && member.device.as_deref() == Some(device))
            {
                let reply = if unposted {
                    let why = serde_json::from_value(answer["unpostedReason"].clone())
                        .unwrap_or(Omission::Paired);
                    RoomReply::Withheld(why)
                } else if let Some(text) = final_text {
                    Self::last_words(text, None, &[], &ask.mail_id())
                } else {
                    RoomReply::Quiet
                };
                let ui = self
                    .received_room_ui(device, &room.id, &member.id, &answer, false)
                    .await?;
                self.finish_reply(&member, ask, reply, ui);
                return Ok(None);
            }
        }
        let error = answer["error"].as_str().map(str::to_owned);
        match answer["state"].as_str() {
            Some("failed") if turn.posted && error.as_deref() == Some(INTERRUPTED) => {
                self.room_end(ask, "replied", None)
            }
            Some(state @ ("stopped" | "failed")) => self.room_end(ask, state, error),
            _ if turn.posted => self.room_end(ask, "replied", None),
            _ => self.room_end(ask, "passed", None),
        }
        self.bots_changed();
        Ok(None)
    }

    /// Takes a question back from a paired host's bot: its mail there, or the turn it runs for it.
    async fn stop_remote(&self, device: &str, ask: &RoomAsk) {
        let stop = json!({
            "action": "roomAskStop",
            "id": ask.bot,
            "room": ask.room,
            "mailId": ask.mail_id(),
        });
        let _ = self.host.bots_on(device, &stop).await;
    }

    /// The question is sent now. A later outbox pass must not restart the idle deadline.
    fn room_sending(&self, ask: &RoomAsk, tab: Option<&ControlTab>) {
        let now = self.now();
        let mut mem = self.mem();
        let run = mem
            .room_runs
            .runs
            .entry(ask.clone())
            .or_insert_with(|| waiting_run(now));
        if !run.sent {
            run.sent = true;
            run.since = now;
            run.before = tab.and_then(|tab| tab.last_run.clone());
        }
        run.held |= tab.is_some();
    }

    /// Asks a bot of this computer in its chat for the room. False: the chat still runs a turn (one just stopped, or the
    /// person's own), and the question goes in after it (`settle_rooms`).
    async fn ask_chat(&self, ask: &RoomAsk, member: &Member) -> R<bool> {
        if let Some(room) = self.room_with_member_files(ask) {
            self.member_files_for(&room, ask.seq, member)?;
        }
        let (chat, handle) = self.room_thread(&ask.room, member).await?;
        let tab = self.reach_bot_chat(&chat, handle.as_ref()).await?;
        let chat = self
            .take_group_model(&member.id, chat.clone(), tab.as_deref())
            .await?
            .unwrap_or(chat);
        if self
            .chat_tab(&chat)
            .is_some_and(|tab| tab.busy || goes_on(&tab))
        {
            return Ok(false);
        }
        // A quit between sending and the receipt can leave the exact payload in the outbox. Do not rebuild
        // it from a newer roster or a different seen cursor: the receiver checks both the id and the payload.
        if let Some(mail) = self.kept_question(ask, &chat) {
            self.mem()
                .room_runs
                .runs
                .insert(ask.clone(), waiting_run(self.now()));
            if let Some(tab) = tab {
                self.room_hand(ask, &tab, &mail).await;
            }
            return Ok(true);
        }
        self.room_gather(ask, member).await;
        let Some(room) = self.rooms().find(&ask.room).cloned() else {
            return Ok(true);
        };
        let members = self.room_members_of(&room);
        let place = |file: &RoomFile| self.room_file_path(file);
        let Some(mut prompt) = ask_text(&room, ask.seq, member, &members, &place) else {
            return fail("Its question is no longer kept.");
        };
        if let Some(id) = self.room_turn(ask).and_then(|turn| turn.followup) {
            prompt.text.push_str(&self.followup_input(
                &id,
                &room.id,
                &member.id,
                None,
                &ask.mail_id(),
            )?);
        }
        if let Some(files) = self.member_files_for(&room, ask.seq, member)? {
            prompt
                .text
                .push_str(&member_file_lines(&files.paths, files.omitted));
        }
        let files = room.question_files(ask.seq, &member.id);
        let paths: Vec<String> = files.into_iter().filter_map(place).collect();
        let media = self.room_media(&paths, &chat).await;
        prompt.text.push_str(&media.note);
        let mut mail = room_mail(
            &ask.mail_id(),
            &format!("the group {}", room.name),
            &prompt.text,
            self.now(),
        );
        mail.instruction = Some(Self::room_instruction(
            &room,
            member,
            &members,
            &prompt.open,
        ));
        mail.attachments.clone_from(&media.set);
        let mut details = session_mail_details(&mail, &chat);
        details[ASK_FIELD] = json!(ask);
        let content = mail_text(&mail);
        prompt.roster.attach(&mail, &content, &mut details, None);
        let kept = OutboxMail {
            id: mail.id.clone(),
            session_path: chat,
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
        // Kept first and sent from there, now or by a later pass: a stop has one place to take it back from.
        if self.host.port().is_closed() || !self.room_turn(ask).is_some_and(|turn| turn.open()) {
            return Ok(true);
        }
        let now = self.now();
        let run = waiting_run(now);
        self.mem().room_runs.runs.insert(ask.clone(), run);
        if let Some(outbox) = self.host.outbox() {
            outbox.keep(kept.clone());
        }
        if let Some(tab) = tab {
            self.room_hand(ask, &tab, &kept).await;
        }
        Ok(true)
    }

    fn kept_question(&self, ask: &RoomAsk, chat: &str) -> Option<OutboxMail> {
        self.host
            .outbox()?
            .kept_for(chat)
            .into_iter()
            .find(|mail| mail.id == ask.mail_id() && RoomAsk::of(mail).as_ref() == Some(ask))
    }

    /// A sweep can see the kept mail before room_next releases the gate. Don't block
    /// other recipients or reuse the tab and path from before a model switch.
    fn retry_after_gate(&self, ask: RoomAsk, gate: Gate) {
        if !self.mem().room_runs.waiting_for_gate.insert(ask.clone()) {
            return;
        }
        let control = self.clone();
        tokio::spawn(async move {
            drop(gate.lock().await);
            control.mem().room_runs.waiting_for_gate.remove(&ask);
            if !control.host.port().is_closed()
                && control
                    .room_turn(&ask)
                    .is_some_and(|turn| turn.open() && !turn.delivered)
            {
                control.redeliver_mail_now().await;
            }
        });
    }

    /// The outbox's pass over a question.
    pub(super) async fn room_redeliver(
        &self,
        ask: RoomAsk,
        tab_id: &str,
        mail: &OutboxMail,
    ) -> Option<MailAnswer> {
        let gate = self.room_gate(&ask.room, &ask.bot);
        let Ok(_entry) = gate.try_lock() else {
            self.retry_after_gate(ask, gate);
            return None;
        };
        // A restored queue must pass room_next's ordering, admission and review checks first.
        if self
            .room_turn(&ask)
            .is_some_and(|turn| turn.restored && !turn.with_member())
            && !self.mem().room_runs.runs.contains_key(&ask)
        {
            return None;
        }
        // One kept from before (its account had to sign in) lets the question that went ahead of it end first.
        if self.room_overtaken(&ask) {
            return None;
        }
        self.room_hand(&ask, tab_id, mail).await
    }

    /// Whether another question of its member is with the member or on its way while `ask` only waits.
    fn room_overtaken(&self, ask: &RoomAsk) -> bool {
        let Some(room) = self.rooms().find(&ask.room).cloned() else {
            return false;
        };
        let mem = self.mem();
        let at_work = |ask: &RoomAsk, turn: &RoomTurn| {
            turn.with_member() || mem.room_runs.runs.contains_key(ask)
        };
        let (mut mine, mut other) = (false, false);
        for (message, turn) in room.open_turns(Some(&ask.bot)) {
            let known = RoomAsk::new(&room.id, message.seq, turn);
            if known == *ask {
                mine = at_work(&known, turn);
            } else {
                other |= at_work(&known, turn);
            }
        }
        other && !mine
    }

    fn room_with_member_files(&self, ask: &RoomAsk) -> Option<RoomRecord> {
        self.rooms()
            .find(&ask.room)
            .filter(|room| {
                room.messages
                    .iter()
                    .any(|p| p.seq == ask.seq && p.member_files.is_some())
            })
            .cloned()
    }

    async fn check_local_recipient(
        &self,
        room: &RoomRecord,
        ask: &RoomAsk,
        tab_id: &str,
        pin: &SessionPin,
    ) -> R<()> {
        let Some(bot) = self
            .room_members_of(room)
            .into_iter()
            .find(|m| m.id == ask.bot && m.device.is_none())
        else {
            return fail("The group attachment recipient changed.");
        };
        let Some(files) = self.member_files_for(room, ask.seq, &bot)? else {
            return fail("The question lost its attachments.");
        };
        // An outbox entry can outlive the folder, the caller's grant or the
        // original chat. Never resolve a peer's path in a local bot folder.
        let Some(post) = room.messages.iter().find(|post| post.seq == ask.seq) else {
            return fail("The group no longer has that question.");
        };
        if files.owner.is_some() {
            self.owner_folder_sources(files).await?;
        } else if files.sender.is_some() {
            self.received_post_root(&room.id, post, files).await?;
        } else {
            self.check_member_folders(&post.author, files).await?;
        }
        // Use the same session pin for the folder check and the mail.
        for path in &files.paths {
            let args = json!({"tabId":tab_id, "expected":pin, "path":path,
                "copied":files.copied(), "file":false});
            if !self
                .host
                .ask::<Value>("folderHeld", args)
                .await
                .is_ok_and(|v| v["held"] == true)
            {
                return fail("The receiving chat did not confirm the attached folder.");
            }
        }
        let Some(current) = self.room_with_member_files(ask) else {
            return fail("The group no longer has that question.");
        };
        if self.member_files_for(&current, ask.seq, &bot)? != Some(files) {
            return fail("The question's attachments changed.");
        }
        Ok(())
    }

    /// Hands a kept question to the tab `tab_id` of its chat, under the member's gate. Its answer, when the chat took it:
    /// from then on the turn is `delivered`. A turn stopped before is never sent, one stopped meanwhile is stopped now.
    async fn room_hand(
        &self,
        ask: &RoomAsk,
        tab_id: &str,
        mail: &OutboxMail,
    ) -> Option<MailAnswer> {
        let (turn, tab) = self.room_ready(ask, tab_id, mail)?;
        // One that is with the chat already goes again only to be counted.
        let mail = if turn.delivered || tab.is_some_and(|tab| tab.busy) {
            mail.clone()
        } else {
            self.room_mail_on_model(ask, tab_id, mail).await?
        };
        let mail = &mail;
        let chat = &mail.session_path;
        let images = match self.host.stored_images_p(mail.attachments.as_ref()).await {
            Ok(images) => images,
            Err(problem) => {
                // It never goes without what it promised.
                if !turn.delivered {
                    self.room_end(ask, "failed", Some(format!("Not asked: {}.", problem.0)));
                    self.bots_changed();
                }
                return None;
            }
        };
        let pin = self.host.pin_at(tab_id, chat, None);
        if !turn.delivered
            && let Some(room) = self.room_with_member_files(ask)
            && let Err(error) = self.check_local_recipient(&room, ask, tab_id, &pin).await
        {
            if self.host.port().is_closed() {
                return None;
            }
            self.room_end(ask, "failed", Some(error.message()));
            self.bots_changed();
            return None;
        }
        // While the files were checked the owner may have stopped the room or changed the chat.
        let (turn, tab) = self.room_ready(ask, tab_id, mail)?;
        if (turn.restored || !turn.delivered && !turn.awaiting_receipt)
            && !self.room_attempt(ask, |turn| {
                turn.retried |= turn.restored;
                turn.restored = false;
                turn.awaiting_receipt = !turn.delivered;
            })
        {
            return None;
        }
        self.room_sending(ask, tab.as_ref());
        let before = tab.and_then(|tab| tab.last_run);
        room_feeds::bind(tab_id, &ask.room, &ask.bot, false);
        let (content, details) = (&mail.content, &mail.details);
        let sent = self
            .host
            .send_mail_with(tab_id, content, details, mail.delivery, &images);
        let answer = for_session(pin, sent).await;
        if self.host.port().is_closed() {
            return None;
        }
        let wanted = match &answer {
            Ok(Some(_)) => self.room_accepted(ask),
            _ => self.room_turn(ask).is_some_and(|turn| turn.open()),
        };
        if !wanted {
            self.room_forget(ask);
            let bot = ask.bot.clone();
            self.stop_chat_run(chat, before, |control| control.is_no_home(&bot, chat))
                .await;
            return None;
        }
        let answer = match answer {
            Ok(answer) => answer?,
            Err(error) => {
                eprintln!(
                    "[rooms] {} not handed over yet: {}",
                    mail.id,
                    error.message()
                );
                return None;
            }
        };
        self.bots_changed();
        // Its turn can have ended before this answer was back.
        self.schedule_rooms_settle();
        Some(answer)
    }

    /// `mail_on_group_model` for the question `ask`. A switch can rename the chat, and the look at it meanwhile must not
    /// take that for a chat that was closed: the question has no run to look at until it is over.
    async fn room_mail_on_model(
        &self,
        ask: &RoomAsk,
        tab_id: &str,
        mail: &OutboxMail,
    ) -> Option<OutboxMail> {
        let run = self.mem().room_runs.runs.remove(ask);
        let on_model = self.mail_on_group_model(&ask.bot, tab_id, mail).await;
        if let Err(error) = &on_model
            && (error.has_code("needs_account") || error.has_code("needs_auth"))
        {
            self.room_blocked(
                ask,
                if error.has_code("needs_auth") {
                    SIGN_IN
                } else {
                    NEEDS_ACCOUNT
                },
            );
            return None;
        }
        if let Some(run) = run
            && self.room_turn(ask).is_some_and(|turn| turn.open())
        {
            let run = RoomRun { held: false, ..run };
            self.mem().room_runs.runs.insert(ask.clone(), run);
        }
        on_model.ok().flatten()
    }

    /// The turn a kept question is for and its chat's tab, when it may go in there now: the turn is open, the chat is
    /// still the room's (never the home chat) and runs nothing of its own. One that can never go in is forgotten.
    fn room_ready(
        &self,
        ask: &RoomAsk,
        tab_id: &str,
        mail: &OutboxMail,
    ) -> Option<(RoomTurn, Option<ControlTab>)> {
        let chat = &mail.session_path;
        let Some(turn) = self.room_turn(ask).filter(RoomTurn::open) else {
            self.room_forget(ask);
            return None;
        };
        if turn.posted
            || (turn.restored && (turn.retried || turn.with_member() && !self.room_may_resume(ask)))
        {
            return None;
        }
        let thread = {
            let rooms = self.rooms();
            let room = rooms.find(&ask.room)?.clone();
            drop(rooms);
            self.room_chat(&room, &ask.bot)
        };
        if thread.as_ref() != Some(chat) {
            // The chat is no longer the room's (the owner made it the home chat): asked anew, in another one.
            if turn.delivered {
                self.room_end(ask, "failed", Some("Its chat was closed.".to_owned()));
            } else {
                self.room_forget(ask);
            }
            return None;
        }
        if self.host.holds(chat, None) || self.host.start_for_mail(tab_id, mail.delivery) {
            return None;
        }
        let tab = self.chat_tab(chat);
        if turn.restored
            && tab.as_ref().is_some_and(|tab| {
                tab.busy
                    || goes_on(tab)
                    || tab.cut_off.is_some()
                    || (turn.with_member() && tab.last_run.is_some())
            })
        {
            return None;
        }
        let sent = self
            .mem()
            .room_runs
            .runs
            .get(ask)
            .is_some_and(|run| run.sent);
        if !turn.delivered && !sent && self.review_dropped(ask) {
            return None;
        }
        let busy = tab.as_ref().is_some_and(|tab| tab.busy);
        (turn.delivered || sent || !busy).then_some((turn, tab))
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
        let kept = room.threads.get(&bot.id);
        if let Some(chat) = kept.and_then(|chat| self.kept_room_chat(&bot, chat)) {
            let resume = self.room_resume(&bot, &chat)?;
            return Ok((chat, resume));
        }
        let (chat, handle) = self.new_room_chat(&bot).await?;
        self.rooms().change(room_id, |record| {
            record.threads.insert(bot.id.clone(), chat.clone());
            record.seen.remove(&bot.id);
        });
        Ok((chat, handle))
    }

    /// How a room chat answers, and whether it may still call another member.
    fn room_instruction(
        room: &RoomRecord,
        member: &Member,
        members: &[Member],
        open: &[Member],
    ) -> String {
        let mut text = format!("Momo posts your final reply in this room. {QUIET_INSTRUCTION}");
        let others = members.iter().filter(|other| other.id != member.id).count();
        if others == 0 {
            return text;
        }
        if open.is_empty() {
            text.push_str(" Leave out @names: this answer asks no other member.");
            return text;
        }
        text.push_str(&format!(
            " Write @Name only to ask a member to answer next. Never mix an owner reply and a task in one message. \
             For both, first use momo_room {{\"action\":\"post\",\"room\":\"{}\",\"text\":…}} for the owner without @names. \
             Then start your final reply with @Name and give only the task. Never repeat a post.",
            room.id
        ));
        if open.len() < others {
            let names: Vec<String> = open
                .iter()
                .map(|other| format!("@{}", other.name))
                .collect();
            text.push_str(&format!(
                " Only {} can still be asked for this question.",
                names.join(", ")
            ));
        }
        text
    }

    /// Use the same chain and leader rules as member_post before reading a
    /// local path. A local-only handoff never needs an archive.
    pub(super) fn sends_folders_away(
        &self,
        room: &RoomRecord,
        bot: &Member,
        said: Said,
        text: &str,
    ) -> bool {
        let members = self.room_members_of(room);
        let author = members.iter().position(|m| m.id == bot.id);
        let names: Vec<_> = members.iter().map(|m| m.name.as_str()).collect();
        let called = mentions_with_cards(text, &names, &[]);
        let base = match said {
            Said::Answer(seq) => ask_at(room, &bot.id, seq),
            _ => None,
        };
        let handed = hand_over(room, &members, author, &called, base.as_ref());
        if handed.is_empty() {
            report(room, &members, author, base.as_ref()).is_some_and(|m| m.device.is_some())
        } else {
            handed.iter().any(|m| m.device.is_some())
        }
    }

    /// A member's post: kept once by its `id`, its questions end as `said` tells, and the members it @mentions are asked
    /// next as far as the chain lets them. One that asks nobody goes to the leader, at the end of the turn it was posted
    /// in. The members asked now.
    pub(super) fn member_post(
        &self,
        room_id: &str,
        bot: &Member,
        text: &str,
        said: Said,
        post: MemberPost,
    ) -> R<Vec<Member>> {
        let MemberPost {
            id,
            mut ui,
            mut files,
            packed,
        } = post;
        let Some(room) = self
            .rooms()
            .find(room_id)
            .filter(|room| room.id == room_id)
            .cloned()
        else {
            return fail("That group is gone.");
        };
        self.room_writable(&room.id)?;
        let id = id.unwrap_or_else(|| new_id("post"));
        let mut prepared = packed.map(|archive| (id.clone(), archive));
        let members = self.room_members_of(&room);
        let names: Vec<&str> = members.iter().map(|member| member.name.as_str()).collect();
        let positions = if text == ui.layout.text {
            ui.layout.offsets.as_slice()
        } else {
            &[]
        };
        let called = mentions_with_cards(text, &names, positions);
        let author = members
            .iter()
            .position(|member| member.id == bot.id && member.device == bot.device);
        if files.is_some() && (author.is_none() || !matches!(said, Said::Unasked | Said::Answer(_)))
        {
            return fail("The attachment sender no longer matches this group.");
        }
        let at = iso(self.now().max(0.0) as u64);
        let mut posted = None;
        let mut updated = false;
        let mut ended = Vec::new();
        // The questions that are with it: a turn can speak before the word that it took its question is back.
        let with_it: Vec<u64> = {
            let mem = self.mem();
            let runs = mem.room_runs.runs.iter();
            runs.filter(|(ask, run)| ask.room == room.id && ask.bot == bot.id && run.sent)
                .map(|(ask, _)| ask.seq)
                .collect()
        };
        // One change: members answering at the same moment share the chain.
        let mut rooms = self.rooms();
        let Some(current) = rooms
            .find(&room.id)
            .filter(|current| current.id == room.id && current.members.contains(&bot.id))
        else {
            return fail("That bot is not in the group.");
        };
        if (ui.direct || !ui.files.is_empty()) && author.is_none() {
            return fail("The picture or card sender no longer matches this group.");
        }
        if let Some(files) = &files {
            if let Some(old) = current.messages.iter().find(|post| post.id == id) {
                if old.author == bot.id
                    && old.member_files.as_ref().is_some_and(|saved| {
                        saved.sender == files.sender
                            && saved.request == files.request
                            && saved.kept_sender == files.kept_sender
                            && saved.receipt == files.receipt
                    })
                {
                    return Ok(Vec::new());
                }
                return fail("That attachment request already belongs to another post.");
            }
            if current.members != room.members
                || current.reply_mode != room.reply_mode
                || !files.valid_paths()
                || files.sender != bot.device
            {
                return fail("The group or its attachments changed.");
            }
        }
        if (files.is_some() || ui.direct || !ui.files.is_empty())
            && let Said::Answer(seq) = said
            && !ask_at(current, &bot.id, seq).is_some_and(|base| {
                base.turn.state == "replied"
                    || base.turn.open() && (base.turn.with_member() || with_it.contains(&seq))
            })
        {
            return fail("That question is no longer accepting attachments.");
        }
        rooms.change(&room.id, |record| {
            let duplicate = record.messages.iter().find(|message| message.id == id);
            if duplicate.is_some_and(|post| post.author != bot.id || ui.messages.is_empty()) {
                return;
            }
            let open: Vec<Base> = record
                .open_turns(Some(&bot.id))
                .filter(|(message, turn)| turn.delivered || with_it.contains(&message.seq))
                .map(|(message, turn)| base_of(message, turn))
                .collect();
            let base = match said {
                Said::Unasked | Said::Elsewhere => None,
                Said::Final(seq) => ask_at(record, &bot.id, seq),
                Said::Answer(seq) => ask_at(record, &bot.id, seq),
                Said::Remote => open.first().cloned().or_else(|| last_ask(record, &bot.id)),
                Said::During => open
                    .iter()
                    .max_by_key(|base| (base.hops, base.turn.handed))
                    .cloned()
                    .or_else(|| last_ask(record, &bot.id)),
            };
            // In a turn the room asked it for, a member hands on as the room's; else it asks on its own.
            let in_turn = base.as_ref().is_some_and(|base| base.turn.open());
            // A mail id names a post, not necessarily a question to this bot. Check the actual
            // turn in this same write, including a stop that raced the paired notice.
            if matches!(said, Said::Answer(_))
                && !base.as_ref().is_some_and(|base| {
                    base.turn.state == "replied"
                        || base.turn.open()
                            && (base.turn.with_member() || with_it.contains(&base.seq))
                })
            {
                if text.is_empty() {
                    return;
                }
                ui = RoomUi::default();
            }
            if duplicate.is_some_and(|post| {
                base.as_ref()
                    .is_none_or(|base| !reply_to(post, &bot.id, base))
            }) {
                return;
            }
            let duplicate = duplicate.is_some();
            if matches!(said, Said::Final(_))
                && base
                    .as_ref()
                    .is_some_and(|base| base.turn.posted && base.turn.followup.is_some())
            {
                return;
            }
            // A repeated id can bring cards that a text-only notice missed. Keep the original
            // owner's answer even if the bot subsequently posted a separate hand-off (#1055).
            if !ui.direct
                && !ui.messages.is_empty()
                && let Some(base) = &base
                && (base.turn.open() || duplicate && base.turn.state == "replied")
                && base.turn.posted
            {
                if base.from_owner
                    && (base.turn.handed != 0 || called.task.is_some())
                    && let Some(task) =
                        mentions_with_cards(&ui.layout.text, &names, &ui.layout.offsets).task
                {
                    ui.owner(task.lead.encode_utf16().count(), &task.owner_text());
                }
                updated = update_reply(
                    record,
                    base,
                    std::mem::take(&mut ui),
                    matches!(said, Said::Final(_)),
                );
            }
            if duplicate {
                return;
            }
            if matches!(said, Said::Final(_)) && !in_turn {
                return;
            }
            let names_lead = names_leader(&record.reply_mode, &members, &called);
            let can_ask = base.is_some() || said == Said::Unasked;
            let mut handed = if can_ask {
                hand_over(record, &members, author, &called, base.as_ref())
            } else {
                Vec::new()
            };
            // Only an actual call can make a second post. A report to the leader is not a call.
            let task = called.task.filter(|_| in_turn && !handed.is_empty());
            let after_post = matches!(said, Said::Final(_))
                && base.as_ref().is_some_and(|base| base.turn.posted);
            if after_post && task.is_none_or(|task| !task.lead.is_empty()) {
                return;
            }
            let goes_on = matches!(said, Said::During | Said::Answer(_)) && in_turn;
            let reporting =
                can_ask && (!text.is_empty() || files.is_some()) && handed.is_empty() && !goes_on;
            if reporting {
                handed.extend(report(record, &members, author, base.as_ref()));
            }
            let admit = bot.device.is_some() && (!in_turn || reporting);
            if let Some(base) = &base {
                let turn = record
                    .messages
                    .iter_mut()
                    .filter(|message| message.seq == base.seq)
                    .flat_map(|message| message.turns.iter_mut())
                    .find(|turn| turn.bot == bot.id);
                if let Some(turn) = turn {
                    turn.handed += handed.len() as u32;
                    turn.posted |= matches!(said, Said::During | Said::Answer(_)) && turn.open();
                    if matches!(said, Said::Answer(_))
                        && matches!(turn.state.as_str(), "passed" | "failed")
                    {
                        // Its host gave it up too early.
                        "replied".clone_into(&mut turn.state);
                        turn.error = None;
                    }
                }
            }
            let ends: Vec<u64> = match said {
                Said::Unasked | Said::Elsewhere | Said::During | Said::Answer(_) => Vec::new(),
                Said::Remote => open.first().map(|base| base.seq).into_iter().collect(),
                Said::Final(seq) => vec![seq],
            };
            for message in record
                .messages
                .iter_mut()
                .filter(|message| ends.contains(&message.seq))
            {
                let seq = message.seq;
                for turn in message.turns.iter_mut() {
                    if turn.bot == bot.id && turn.open() {
                        "replied".clone_into(&mut turn.state);
                        turn.delivered = true;
                        turn.clear_pending_ui();
                        ended.push(RoomAsk::new(&room.id, seq, turn));
                    }
                }
            }
            for ask in &ended {
                record.asked.insert(bot.id.clone(), ask.seq);
                record.end_carried(&bot.id, ask.seq, "replied", true);
            }
            let post = |id, text, turns, ui: RoomUi| RoomMessage {
                id,
                at: at.clone(),
                author: bot.id.clone(),
                name: bot.name.clone(),
                text,
                direct_ui: ui.direct,
                ui_in_room: !ui.files.is_empty(),
                ui_files: ui.files,
                ui_messages: ui.messages,
                ui_offsets: ui.layout.offsets,
                hops: base.as_ref().map_or(0, |base| base.hops + 1),
                root: base.as_ref().map_or(0, |base| base.root),
                turns,
                ..RoomMessage::default()
            };
            // Split only a direct answer to the owner. In a bot conversation the introduction can be part of
            // the task. Keep both parts in one write and chain, with the original id on the last for retries.
            let text = if let Some(task) = task
                && base.as_ref().is_some_and(|base| base.from_owner)
            {
                let owner = task.owner_text();
                if !owner.is_empty() || ui.visible && !ui.direct {
                    ui.owner(task.lead.encode_utf16().count(), &owner);
                    record.post(post(
                        new_id("post"),
                        owner,
                        Vec::new(),
                        std::mem::take(&mut ui),
                    ));
                }
                task.text
            } else {
                text
            };
            let turns = handed
                .iter()
                .map(|member| RoomTurn {
                    admit,
                    report: reporting
                        && !names_lead
                        && says_finished(text)
                        && files.is_none()
                        && ui.messages.is_empty(),
                    ..turn_of(member, &at)
                })
                .collect();
            // Only the hand-off owns the files when prose and an addressed task split.
            // A report with files always gets its own delivery and admission check.
            if let Some(files) = &mut files {
                // A delayed report is still for the leader selected at post time.
                let later = (goes_on && handed.is_empty())
                    .then(|| report(record, &members, author, base.as_ref()))
                    .flatten();
                files.targets = handed
                    .iter()
                    .chain(&later)
                    .map(|m| (m.id.clone(), m.device.clone()))
                    .collect();
            }
            let mut message = post(id, text.to_owned(), turns, ui);
            message.member_files = files;
            record.post(message);
            posted = Some(handed);
        });
        drop(rooms);
        for ask in &ended {
            self.room_forget(ask);
        }
        let Some(handed) = posted else {
            if updated {
                self.bots_changed();
            }
            return Ok(Vec::new());
        };
        for member in &handed {
            let prepared = if member.device.is_some() {
                prepared.take()
            } else {
                None
            };
            self.room_pump(&room.id, &member.id, prepared);
        }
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
            if !self.host.port().is_closed() && self.rooms_running() {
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
        self.room_sweep();
        let rooms: Vec<RoomRecord> = self
            .rooms()
            .all()
            .iter()
            .filter(|room| room.open_turns(None).next().is_some())
            .cloned()
            .collect();
        for room in rooms {
            let members = self.room_members_of(&room);
            let listed = |bot: &str| members.iter().any(|member| member.id == bot);
            for (message, turn) in room.open_turns(None).filter(|(_, turn)| !listed(&turn.bot)) {
                let ask = RoomAsk::new(&room.id, message.seq, turn);
                let why = format!("{} is on no computer paired with this one.", turn.name);
                self.room_end(&ask, "failed", Some(why));
                self.bots_changed();
            }
            for member in &members {
                if let Some((ask, delivered)) = self.room_current(&room, &member.id) {
                    match &member.device {
                        None => self.settle_member(member, &ask).await,
                        // Its host says how it ends, also to a launch after the one that asked.
                        Some(device) if delivered => self.room_watched(&ask, device),
                        Some(_) => {}
                    }
                }
                // Questions behind a turn that ended or was stopped, or that a relaunch cut off on their way.
                if self.room_waiting(&room.id, &member.id).is_some()
                    && self.room_gate(&room.id, &member.id).try_lock().is_ok()
                {
                    self.room_pump(&room.id, &member.id, None);
                }
            }
        }
    }

    async fn settle_member(&self, member: &Member, ask: &RoomAsk) {
        let now = self.now();
        // Whether a tab held the chat comes before the chat, and the tab under the runs' lock: a chat or a tab made
        // meanwhile must not count as closed, nor an outcome from before the question as its own.
        let held = {
            let mem = self.mem();
            mem.room_runs.runs.get(ask).is_some_and(|run| run.held)
        };
        let Some(room) = self.rooms().find(&ask.room).cloned() else {
            return;
        };
        // As it is now: it may have ended while the members before this one were looked at.
        let turn = ask_at(&room, &ask.bot, ask.seq).map(|base| base.turn);
        let Some(turn) = turn.filter(RoomTurn::open) else {
            return;
        };
        let delivered = turn.with_member();
        let chat = self.room_chat(&room, &member.id);
        let tab_now = || chat.as_ref().and_then(|chat| self.chat_tab(chat));
        if !delivered {
            let on_its_way = {
                let mut mem = self.mem();
                let tab = tab_now();
                mem.room_runs.runs.get_mut(ask).map(|run| {
                    let seen = RoomRun {
                        held,
                        // No receipt yet. Its last outcome cannot confirm delivery by itself.
                        sent: false,
                        ..run.clone()
                    };
                    let look = look(&seen, tab.as_ref(), now);
                    run.held |= tab.is_some();
                    if tab.as_ref().is_some_and(|tab| tab.busy || goes_on(tab)) {
                        run.since = now;
                    }
                    (run.sent, look)
                })
            };
            let Some((sent, look)) = on_its_way else {
                return;
            };
            if chat
                .as_ref()
                .is_some_and(|chat| self.host.holds(chat, None))
            {
                let why = format!("{} is paused.", member.name);
                self.room_end(ask, "failed", Some(why));
                self.bots_changed();
            } else if let Look::Lost(why) = look {
                if !sent && !turn.awaiting_receipt && (tab_now().is_none() || account_error(&why)) {
                    if let Ok(_entry) = self.room_gate(&ask.room, &ask.bot).try_lock() {
                        self.mem().room_runs.runs.remove(ask);
                    }
                } else {
                    self.room_end(ask, "failed", Some(why));
                    self.bots_changed();
                }
            } else if !sent
                && self
                    .host
                    .outbox()
                    .is_none_or(|outbox| !outbox.holds(&ask.mail_id()))
                && let Ok(_entry) = self.room_gate(&ask.room, &ask.bot).try_lock()
            {
                // Its mail is gone unsent (too many waited): it is asked again.
                self.mem().room_runs.runs.remove(ask);
            }
            return;
        }
        let (look, tab, found) = {
            let mut mem = self.mem();
            let tab = tab_now();
            let found = !mem.room_runs.runs.contains_key(ask);
            let run = mem
                .room_runs
                .runs
                .entry(ask.clone())
                .or_insert_with(|| RoomRun {
                    before: tab.as_ref().and_then(|tab| tab.last_run.clone()),
                    sent: true,
                    ..waiting_run(now)
                });
            let seen = RoomRun {
                held,
                ..run.clone()
            };
            let look = look(&seen, tab.as_ref(), now);
            run.held |= tab.is_some();
            if tab.as_ref().is_some_and(|tab| tab.busy || goes_on(tab)) {
                run.since = now;
            }
            (look, tab, found)
        };
        if !self.room_still(ask) {
            return;
        }
        // A post alone is enough to close an idle restored question. If we saw the turn finish,
        // its final words may still address another member after the answer to the owner (#1055).
        if turn.restored
            && (turn.posted || !turn.pending_ui.is_empty())
            && !matches!(look, Look::Ended(_))
            && !tab.as_ref().is_some_and(|tab| tab.busy || goes_on(tab))
        {
            self.finish_reply(
                member,
                ask,
                RoomReply::Quiet,
                RoomUi::saved(turn.pending_ui, turn.pending_layout),
            );
            return;
        }
        if let Some(tab) = &tab {
            if tab.status == TabStatus::Running
                && !tab.settling
                && !goes_on(tab)
                && look == Look::Wait
            {
                room_feeds::bind(&tab.tab_id, &room.id, &member.id, true);
            } else if tab.settling || goes_on(tab) {
                room_feeds::release(Some(&room.id), Some(&member.id));
            }
        }
        if found
            && turn.restored
            && !turn.retried
            && !turn.posted
            && look == Look::Wait
            && let Some(chat) = chat.as_deref()
        {
            self.restore_question(ask, chat).await;
        }
        match (look, tab) {
            (Look::Lost(why), _) => {
                if turn.posted && why == INTERRUPTED {
                    self.room_end(ask, "replied", None);
                } else {
                    self.room_end(ask, "failed", Some(why));
                }
                self.bots_changed();
            }
            (Look::Ended(outcome), Some(tab)) => {
                self.settle_run(member, ask, &outcome, &tab, &turn).await;
            }
            _ => {}
        }
    }

    fn room_may_resume(&self, ask: &RoomAsk) -> bool {
        matches!(self.review_state(&ask.room, ask.seq), ReviewState::Open)
    }

    /// The normal outbox pass only sees open tabs. An unanswered turn may still have its original
    /// mail even if no layout brings the chat back. Never make a new chat for it.
    async fn restore_question(&self, ask: &RoomAsk, chat: &str) {
        let Ok(_entry) = self.room_gate(&ask.room, &ask.bot).try_lock_owned() else {
            return;
        };
        let Ok(bot) = self.bot_named(&ask.bot) else {
            return;
        };
        if bot.paused
            || !self.room_may_resume(ask)
            || self.kept_room_chat(&bot, chat).is_none()
            || self.host.port().is_closed()
        {
            return;
        }
        let Some(mail) = self.kept_question(ask, chat) else {
            return;
        };
        let tab = match self.chat_tab(chat) {
            Some(tab) => tab.tab_id,
            None => {
                let Ok(handle) = self.room_resume(&bot, chat) else {
                    return;
                };
                let Ok(Some(id)) = self.reach_bot_chat(chat, handle.as_ref()).await else {
                    return;
                };
                id
            }
        };
        if let Some(answer) = self.room_hand(ask, &tab, &mail).await
            && answer.duplicate
            && answer.journaled
            && let Some(outbox) = self.host.outbox()
        {
            outbox.settle(&mail.id);
        }
    }

    /// One run ended: its last words are the member's post, a failure says why.
    async fn settle_run(
        &self,
        member: &Member,
        ask: &RoomAsk,
        outcome: &RunOutcome,
        tab: &ControlTab,
        turn: &RoomTurn,
    ) {
        let end = |state: &str, error: Option<String>| {
            self.room_end(ask, state, error);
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
        let (reply, ui) = self
            .room_result(
                tab,
                &ask.mail_id(),
                &turn.pending_ui,
                &turn.pending_layout,
                Some(outcome),
            )
            .await;
        if turn.followup.is_some() {
            if !tab
                .session_path
                .as_deref()
                .is_some_and(|chat| self.still_asked_in(&ask.bot, chat, true))
            {
                return end("failed", Some(INTERRUPTED.into()));
            }
            if matches!(reply, RoomReply::Quiet)
                && outcome
                    .reply
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty())
            {
                return self.finish_reply(member, ask, reply, RoomUi::default());
            }
        }
        self.finish_reply(member, ask, reply, ui);
    }

    /// Finish a local turn or the final receipt from its paired host. Even a quiet turn can have cards.
    fn finish_reply(&self, member: &Member, ask: &RoomAsk, reply: RoomReply, mut ui: RoomUi) {
        // A stop that came first keeps its word: nothing is posted for a turn that is no longer open.
        let Some(base) = self.room_base(ask).filter(|base| base.turn.open()) else {
            return;
        };
        let turn = &base.turn;
        let end = |omission: Option<Omission>| {
            let failed = omission.is_some() && base.from_owner && !turn.posted;
            let state = if failed {
                "failed"
            } else if turn.posted {
                "replied"
            } else {
                "passed"
            };
            self.room_end_with_notice(ask, state, failed.then(|| UNPOSTED.into()), omission);
            self.bots_changed();
        };
        if turn.followup.is_some() {
            // An explicit post is the entire public answer. Never append private closing
            // notes, even when they name a member or were written beside a card.
            if turn.posted {
                return end(None);
            }
            if matches!(reply, RoomReply::Quiet) {
                ui.layout = Default::default();
            }
        }
        let words = match &reply {
            RoomReply::Text(text) => text.as_str(),
            RoomReply::Quiet => "",
            RoomReply::Withheld(why) => {
                if !turn.posted {
                    return end(Some(*why));
                }
                ui.layout = Default::default();
                ""
            }
        };
        // Check after merging any card continuation. A repeated post or a paragraph
        // already visible beside a card is not a missing answer.
        let skipped = || match &reply {
            RoomReply::Withheld(why) => Some(*why),
            RoomReply::Quiet => None,
            RoomReply::Text(text) => {
                let shown = self.rooms().find(&ask.room).is_some_and(|room| {
                    room.messages.iter().any(|post| {
                        reply_to(post, &ask.bot, &base)
                            && post
                                .text
                                .strip_suffix(text)
                                .is_some_and(|lead| lead.is_empty() || lead.ends_with('\n'))
                    })
                });
                (!shown).then_some(if text.starts_with('@') {
                    Omission::Unavailable
                } else {
                    Omission::ExplicitPost
                })
            }
        };
        // A previous handoff may have called *another* member. Only the chain
        // in member_post knows whether this new task can still reach someone.
        let words = if turn.posted {
            if words.starts_with('@') {
                words.to_owned()
            } else {
                String::new()
            }
        } else {
            ui.complete(words)
        };
        if words.is_empty() && !ui.visible && (!turn.posted || ui.messages.is_empty()) {
            return end(skipped());
        }
        let id = format!("reply-{}-{}-{}", ask.room, ask.seq, ask.bot);
        let said = Said::Final(ask.seq);
        match self.member_post(
            &ask.room,
            member,
            &words,
            said,
            MemberPost {
                id: Some(id),
                ui,
                ..Default::default()
            },
        ) {
            // The address after a tool post did not reach anyone. Finish with the post we already have.
            Ok(asked) if turn.posted && asked.is_empty() => end(skipped()),
            Ok(_) => {}
            Err(error) => eprintln!(
                "[rooms] {}'s answer was not posted: {}",
                member.name,
                error.message()
            ),
        }
    }

    /// Read the transcript once, after the last-text query. A later turn can have
    /// taken over either the short outcome or that query, including with the same prefix.
    pub(super) async fn room_result(
        &self,
        tab: &ControlTab,
        mail: &str,
        saved: &[Value],
        layout: &RoomLayout,
        outcome: Option<&RunOutcome>,
    ) -> (RoomReply, RoomUi) {
        let start = outcome
            .and_then(|last| last.reply.as_deref())
            .unwrap_or("")
            .trim();
        let deadline = || Deadline::Ms(self.tuning.state_timeout_ms);
        let whole = if start.is_empty() {
            None
        } else {
            let command = json!({ "type": "get_last_assistant_text" });
            for_session(
                tab.pin(),
                self.host.command(&tab.tab_id, &command, deadline()),
            )
            .await
            .ok()
            .filter(|answer| answer.success)
            .and_then(|answer| answer.data)
            .and_then(|data| data["text"].as_str().map(str::to_owned))
        };
        let history = self.ui_transcript(tab, deadline()).await;
        let ui = RoomUi::replay(&history, mail, saved, layout);
        let reply =
            if !start.is_empty() && outcome.is_some_and(|last| last.stop_reason == "toolUse") {
                RoomReply::Withheld(Omission::Interrupted)
            } else if outcome.is_some() {
                Self::last_words(start, whole.as_deref(), &history, mail)
            } else {
                RoomReply::Quiet
            };
        (reply, ui)
    }

    fn last_words(start: &str, whole: Option<&str>, history: &[Value], mail: &str) -> RoomReply {
        let mut scoped = None;
        if let Some((turn, later)) = turn_messages(history, mail) {
            // An intervening tool call with no assistant prose cannot supply the outcome's text.
            let replaced = later.iter().any(|m| {
                m["role"] == "assistant"
                    && (m["content"].is_string()
                        || m["content"]
                            .as_array()
                            .is_some_and(|parts| parts.iter().any(|p| p["type"] == "text")))
            });
            scoped = recorded_final(turn, start, replaced);
            if replaced && scoped.is_none() {
                return RoomReply::Withheld(Omission::Interrupted);
            }
        }
        // The outcome inserts newlines between blocks. The lane concatenates them. Only use that match
        // to suppress the same quiet reply, never to post different words. Check before truncation.
        let whole = whole.map(str::trim);
        let words = scoped
            .as_deref()
            .map(str::trim)
            .or_else(|| whole.filter(|whole| whole.starts_with(start)))
            .unwrap_or(start);
        if words.is_empty() {
            return RoomReply::Quiet;
        }
        let quiet = quiet_result(words).then_some(words).or_else(|| {
            whole.filter(|text| {
                words.contains('\n')
                    && quiet_result(text)
                    && text.replace('\n', "") == words.replace('\n', "")
            })
        });
        if let Some(text) = quiet {
            return if without_no_reply_tail(text).trim().is_empty() {
                RoomReply::Quiet
            } else {
                RoomReply::Withheld(Omission::QuietMarker)
            };
        }
        RoomReply::Text(match words.char_indices().nth(POST_MAX - 1) {
            Some((cut, last)) if cut + last.len_utf8() < words.len() => {
                format!("{}…", &words[..cut])
            }
            _ => words.to_owned(),
        })
    }

    // ---- stop -----------------------------------------------------------------------------------------------------------

    /// Stop only running members and their queues. A saved question is withdrawn only by its own row.
    pub(super) async fn room_stop(&self, id: &str, bot: Option<&str>, saved: Option<u64>) -> R<()> {
        let Some(room) = self.rooms().find(id).cloned() else {
            return refuse(GONE, "That group is gone.");
        };
        if let Some(bot) = bot
            && !room.members.iter().any(|member| member == bot)
        {
            return fail("That bot is not in the group.");
        }
        if let Some(seq) = saved {
            if bot.is_none() {
                return fail("Name the member whose saved message to cancel.");
            }
            // A stale click must never stop a run that has since started or a later question.
            self.stop_matching(&room, bot, |message, turn| {
                message.seq == seq && turn.error.is_some()
            })
            .await;
        } else {
            // A question that went ahead of a saved one runs, or is about to.
            let running: HashSet<_> = room
                .open_turns(bot)
                .filter(|(_, turn)| turn.error.is_none())
                .filter(|(message, turn)| {
                    let ask = RoomAsk::new(&room.id, message.seq, turn);
                    turn.with_member()
                        || self.mem().room_runs.runs.contains_key(&ask)
                        || room
                            .next_turn(&turn.bot)
                            .is_some_and(|(next, _)| next.seq == message.seq)
                })
                .map(|(_, turn)| turn.bot.as_str())
                .collect();
            self.stop_matching(&room, bot, |_, turn| {
                turn.error.is_none() && running.contains(turn.bot.as_str())
            })
            .await;
        }
        Ok(())
    }

    /// Stops what `room` (the record before a change) had open, for a member leaving or the whole group.
    pub(super) async fn stop_turns(&self, room: &RoomRecord, bot: Option<&str>) {
        self.stop_matching(room, bot, |_, _| true).await;
    }

    pub(super) async fn stop_matching(
        &self,
        room: &RoomRecord,
        bot: Option<&str>,
        include: impl Fn(&RoomMessage, &RoomTurn) -> bool,
    ) {
        let open: Vec<(RoomAsk, bool)> = room
            .open_turns(bot)
            .filter(|(message, turn)| include(message, turn))
            .map(|(message, turn)| {
                let ask = RoomAsk::new(&room.id, message.seq, turn);
                let watching = turn.awaiting_receipt
                    && self
                        .mem()
                        .room_runs
                        .runs
                        .get(&ask)
                        .is_some_and(|run| run.watched);
                (ask, turn.with_member() || watching)
            })
            .collect();
        // What is with its member, and the outcome its chat showed before. The rest only waited: ending it withdraws it.
        let mut working: Vec<(RoomAsk, bool, Option<RunOutcome>)> = Vec::new();
        for (ask, delivered) in open {
            let run = self.mem().room_runs.runs.get(&ask).cloned();
            self.room_end(&ask, "stopped", None);
            if delivered || run.as_ref().is_some_and(|run| run.sent) {
                working.push((ask, delivered, run.and_then(|run| run.before)));
            }
        }
        self.bots_changed();
        let members = self.room_members_of(room);
        let stops = working.into_iter().map(|(ask, delivered, before)| {
            let device = members
                .iter()
                .find(|member| member.id == ask.bot)
                .and_then(|member| member.device.clone());
            async move {
                if let Some(device) = device {
                    // One still on its way there is taken back once the host answered (`ask_remote`).
                    if delivered {
                        // Held meanwhile: the host hears of the member's next question after the stop.
                        let gate = self.room_gate(&ask.room, &ask.bot);
                        let _entry = gate.lock().await;
                        self.stop_remote(&device, &ask).await;
                    }
                } else if let Some(chat) = self.room_chat(room, &ask.bot) {
                    // Held from here on: the member's next question waits until this one is over.
                    let gate = self.room_gate(&ask.room, &ask.bot);
                    let held = gate.clone().try_lock_owned().ok();
                    if self.stop_chat(&chat).await || (!delivered && held.is_none()) {
                        // One being sent this moment is stopped where it is sent (`room_hand`). One whose sending
                        // failed may have arrived all the same.
                        return;
                    }
                    let control = self.clone();
                    tokio::spawn(async move {
                        let _entry = match held {
                            Some(held) => held,
                            None => gate.lock_owned().await,
                        };
                        let still = |control: &AgentControl| control.is_no_home(&ask.bot, &chat);
                        control.stop_chat_run(&chat, before, still).await;
                    });
                }
            }
        });
        futures_util::future::join_all(stops).await;
    }

    /// Stops the turn a question that was just handed to `chat` runs, waiting for it to start: over is a chat that shows
    /// another outcome than `before`. Under the member's gate, so no other question's turn can be the one it stops.
    /// `still` is asked at the very moment of the stop: the chat may have become the bot's home meanwhile.
    pub(super) async fn stop_chat_run(
        &self,
        chat: &str,
        before: Option<RunOutcome>,
        still: impl Fn(&AgentControl) -> bool,
    ) {
        let _ = self.host.fresh().await;
        let started = self.host.wait_for(Some(STOP_WATCH_MS), |state| {
            let mut tabs = state.tabs.iter();
            let tab =
                tabs.find(|tab| tab.device.is_none() && tab.session_path.as_deref() == Some(chat))?;
            if tab.busy || goes_on(tab) {
                Some(true)
            } else {
                (tab.last_run != before).then_some(false)
            }
        });
        if started.await == Some(true) && still(self) {
            self.stop_chat(chat).await;
        }
    }

    /// Whether `chat` is not the home of `bot`: a room never stops a home chat, also one it asked before.
    fn is_no_home(&self, bot: &str, chat: &str) -> bool {
        let bots = self.bots();
        bots.find(bot)
            .is_none_or(|bot| bot.home.as_deref() != Some(chat))
    }
}

/// Only a completed final in the question's own slice can stand in for a missing or
/// replaced outcome. Older histories without a stop reason must match a nonempty prefix.
fn recorded_final(turn: &[Value], start: &str, replaced: bool) -> Option<String> {
    let last = turn.iter().rfind(|m| m["role"] == "assistant")?;
    let complete = last["stopReason"] == "stop";
    if !complete && (!replaced || !last["stopReason"].is_null() || start.is_empty()) {
        return None;
    }
    let content: Content = Content::deserialize(&last["content"]).ok()?;
    if let Content::Blocks(blocks) = &content {
        if blocks
            .iter()
            .any(|block| matches!(block, Block::ToolCall { .. }))
        {
            return None;
        }
        // The marker itself may be split and the live last-text query may already
        // belong to a later turn. Joining without separators can suppress, never publish.
        let together: String = blocks
            .iter()
            .filter_map(|block| match block {
                Block::Text(text) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        if quiet_result(&together) {
            return Some(together);
        }
    }
    let words = content_text(Some(&content));
    let text = words.trim();
    (!text.is_empty() && (complete && replaced || text.starts_with(start))).then_some(words)
}

/// Who may still be asked, both when a turn starts and after it posts its answer to the owner.
pub(super) fn available_members(
    room: &RoomRecord,
    seq: u64,
    member: &Member,
    members: &[Member],
) -> Vec<Member> {
    let author = members.iter().position(|other| other.id == member.id);
    let everyone = Mentions {
        everyone: true,
        ..Mentions::default()
    };
    let base = ask_at(room, &member.id, seq);
    hand_over(room, members, author, &everyone, base.as_ref())
}

/// The members `author` hands to, by the chain of the question it answers. A stopped turn hands to nobody.
fn hand_over(
    record: &RoomRecord,
    members: &[Member],
    author: Option<usize>,
    called: &Mentions<'_>,
    base: Option<&Base>,
) -> Vec<Member> {
    if base.is_some_and(|base| base.turn.state == "stopped") {
        return Vec::new();
    }
    let chain = chain_of(record, members, author, base);
    handoffs(members.len(), author, called, &chain)
        .into_iter()
        .map(|index| members[index].clone())
        .collect()
}

/// How far the chain is that a post of `author` goes on in.
fn chain_of(
    record: &RoomRecord,
    members: &[Member],
    author: Option<usize>,
    base: Option<&Base>,
) -> Chain {
    let place = |id: &str| members.iter().position(|member| member.id == id);
    base.map_or_else(Chain::default, |base| Chain {
        hops: base.hops + 1,
        called: record
            .chain_calls(base.root)
            .filter(|(from, _)| author.is_some() && place(from) == author)
            .filter_map(|(_, to)| place(to))
            .collect(),
        asks: record.chain_calls(base.root).count(),
    })
}

/// The leader, when it hears a post of `author` that handed on to nobody. A stopped turn reports to nobody.
fn report(
    record: &RoomRecord,
    members: &[Member],
    author: Option<usize>,
    base: Option<&Base>,
) -> Option<Member> {
    if base.is_some_and(|base| base.turn.state == "stopped") {
        return None;
    }
    let ids: Vec<&str> = members.iter().map(|member| member.id.as_str()).collect();
    let chain = chain_of(record, members, author, base);
    let lead = reports_to(&record.reply_mode, &ids, author, &chain)?;
    Some(members[lead].clone())
}

/// Whether a post calls the group's leader by name. It then has a question of its own, also when it reaches the leader
/// only as a report.
fn names_leader(mode: &str, members: &[Member], called: &Mentions<'_>) -> bool {
    let ids: Vec<&str> = members.iter().map(|member| member.id.as_str()).collect();
    leader(mode, &ids).is_some_and(|lead| called.everyone || called.members.contains(&lead))
}

/// A member has one turn of a room at a time: its newest posts in the chain answer this question.
fn reply_to(post: &RoomMessage, bot: &str, base: &Base) -> bool {
    post.relay.is_none()
        && post.author == bot
        && post.root == base.root
        && post.hops == base.hops + 1
        && post.seq > base.seq
}

/// A delayed notice may fill a missing card. Only the completed turn can replace an existing one,
/// so a replay of an older post cannot undo a later update or deletion.
fn update_reply(record: &mut RoomRecord, base: &Base, ui: RoomUi, complete: bool) -> bool {
    // A later momo_ui call has its own replay. It cannot replace a self-contained
    // card from a tool post or re-publish that post's words.
    let relevant = |post: &RoomMessage| reply_to(post, &base.turn.bot, base);
    let first = record.messages.iter().find(|p| relevant(p));
    if complete
        && ui.visible
        && let Some(first) = first.filter(|p| p.direct_ui)
        && record
            .messages
            .iter()
            .filter(|p| relevant(p))
            .all(|p| p.direct_ui)
    {
        if record
            .messages
            .iter()
            .any(|p| relevant(p) && p.ui_messages == ui.messages)
        {
            return false;
        }
        let owner = RoomMessage {
            id: new_id("post"),
            at: first.at.clone(),
            author: first.author.clone(),
            name: first.name.clone(),
            root: first.root,
            hops: first.hops,
            ui_messages: ui.messages,
            ui_in_room: !ui.files.is_empty(),
            ui_files: ui.files,
            ..RoomMessage::default()
        };
        record.post(owner);
        return true;
    }
    let Some(reply) = record
        .messages
        .iter_mut()
        .filter(|post| !post.direct_ui && relevant(post))
        .max_by_key(|post| (!post.ui_messages.is_empty(), post.turns.is_empty()))
    else {
        return false;
    };
    if reply.ui_messages == ui.messages {
        // A hand-off can be the last tool. The bot may still finish the owner's
        // paragraph after it without making another card.
        if complete
            && base.from_owner
            && base.turn.handed != 0
            && reply.turns.is_empty()
            && !ui.layout.is_empty()
            && ui.layout.text != reply.text
            && ui.layout.text.starts_with(&reply.text)
        {
            reply.text = ui.layout.text;
            reply.ui_offsets = ui.layout.offsets;
            return true;
        }
        // The first copy can come from a peer that only knew the flat replay.
        if reply.ui_offsets.is_empty() && !ui.layout.is_empty() && reply.text == ui.layout.text {
            reply.ui_offsets = ui.layout.offsets;
            return true;
        }
        return false;
    }
    if !complete && !reply.ui_messages.is_empty() {
        return false;
    }
    if base.from_owner && !reply.turns.is_empty() && reply.text.starts_with('@') {
        // The only existing post was a task. Its id, sequence and running turns must stay put.
        if !ui.visible {
            return false;
        }
        let owner = RoomMessage {
            id: new_id("post"),
            at: reply.at.clone(),
            author: reply.author.clone(),
            name: reply.name.clone(),
            root: reply.root,
            hops: reply.hops,
            text: ui.layout.text,
            ui_offsets: ui.layout.offsets,
            ui_in_room: !ui.files.is_empty(),
            ui_files: ui.files,
            ui_messages: ui.messages,
            ..RoomMessage::default()
        };
        record.post(owner);
    } else {
        ui.update(reply);
    }
    true
}

/// Asks the leader about the last post of the turn `ask`, which just ended, unless that post handed on. The leader, when
/// it is asked.
fn report_turn(
    record: &mut RoomRecord,
    members: &[Member],
    ask: &RoomAsk,
    at: &str,
) -> Option<Member> {
    let base = ask_at(record, &ask.bot, ask.seq)?;
    let author = members.iter().position(|member| member.id == ask.bot);
    let lead = report(record, members, author, Some(&base))?;
    let mode = record.reply_mode.clone();
    let post = record
        .messages
        .iter_mut()
        .rev()
        .find(|post| reply_to(post, &ask.bot, &base))?;
    if !post.turns.is_empty() || (post.text.is_empty() && post.member_files.is_none()) {
        return None;
    }
    let names: Vec<&str> = members.iter().map(|member| member.name.as_str()).collect();
    let called = mentions_with_cards(&post.text, &names, &post.ui_offsets);
    let plain = !names_leader(&mode, members, &called)
        && says_finished(&post.text)
        && post.member_files.is_none()
        && post.ui_messages.is_empty();
    post.turns.push(RoomTurn {
        admit: author.is_some_and(|at| members[at].device.is_some()),
        report: plain,
        ..turn_of(&lead, at)
    });
    let mut asked = record
        .messages
        .iter_mut()
        .filter(|post| post.seq == ask.seq);
    let mut turns = asked.next()?.turns.iter_mut();
    turns.find(|turn| turn.bot == ask.bot)?.handed += 1;
    Some(lead)
}

pub(super) fn turn_of(member: &Member, at: &str) -> RoomTurn {
    RoomTurn {
        bot: member.id.clone(),
        name: member.name.clone(),
        state: "asked".to_owned(),
        at: at.to_owned(),
        offline: member.offline,
        ..RoomTurn::default()
    }
}

/// A question not sent yet.
fn waiting_run(now: f64) -> RoomRun {
    RoomRun {
        before: None,
        sent: false,
        held: false,
        watched: false,
        since: now,
    }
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
            sent: true,
            held: true,
            watched: false,
            since: 0.0,
        }
    }

    #[test]
    fn a_question_ends_with_the_first_outcome_after_it() {
        let old = json!({ "id": 1, "stopReason": "stop", "reply": "old" });
        let new = json!({ "id": 2, "stopReason": "stop", "reply": "new" });
        assert_eq!(
            look(&run(), Some(&tab(json!({ "lastRun": old }))), 1.0),
            Look::Wait
        );
        assert!(matches!(
            look(&run(), Some(&tab(json!({ "lastRun": old }))), LOST_MS + 1.0),
            Look::Lost(_)
        ));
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
    fn a_question_without_its_run_waits_then_says_so() {
        let found = RoomRun {
            before: None,
            held: false,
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
