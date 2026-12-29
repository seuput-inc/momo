//! A group's leader looks first at what its members ask the owner (control-tools.md › Bots, items and rooms › Groups and
//! rooms, #1030). A member's item that waits on the owner (`needs_you` with a question) becomes a post of that member in
//! the room that asks the leader, so the owner reads there what the leader was asked and what it made of it.
//!
//! The computer that keeps the group does this for all of its members, its own bots and paired hosts' ones from their
//! copies. The leader's `@member` answer goes to that member like any hand-off, and the member closes its own question
//! (`momo_item` `self_decide` or `withdraw`). Nothing here answers a question: the owner's answer is the owner's alone,
//! and the question stays on the board meanwhile.
//!
//! **A question goes to a leader once, ever.** `RoomRecord.reviews` is written with the post. What a bot already asked
//! when it joins, when the group gets a leader or another one, or when this first runs stays with the owner; of a
//! computer that is away then, what it says first once it is back. So does what a paired computer's bot asks while the
//! leader takes no messages from that computer (`takes_all`), as a post from there would be refused; each question that
//! goes to a leader here is one of that computer's requests for today, like such a post. So does what the leader
//! itself asks, a question that only rewords one the leader had, the next one on an item whose question the leader left
//! to the owner, and one after `IN_A_ROW` on the same item, until the owner answers something there. A question waits,
//! and is not used up, while the leader or the member is away or paused or the item is snoozed. The leader gets one at a
//! time, each looked at again right before it goes: one that is over ends, and one whose computer went away meanwhile is
//! taken back and brought again if it is still open when that computer is back.

use std::slice;

use serde_json::Value;

use super::super::AgentControl;
use super::super::fail::{R, fail};
use super::items::ask_words;
use super::room_runs::turn_of;
use super::rooms::{Member, POST_MAX};
use crate::agentctl::journal::items::{ItemDecision, ItemQuestion, ItemRecord, parse_iso};
use crate::agentctl::journal::rooms::{ItemReviews, RoomMessage, RoomRecord, RoomReview};
use crate::agentctl::rules::rooms::leader;
use crate::aimemory::value::iso;

/// Questions of one item a leader gets in a row without an answer of the owner's there: two bots that keep deciding
/// and asking anew end here.
const IN_A_ROW: usize = 3;

/// What only the owner decides, whoever leads.
const OWNERS: &str = "payment, publishing or deploying to others, deletion outside Momo's automatic cleanup rules, \
                      security or credentials, the product's direction, or anything the owner must approve";

/// An open question of a member to the owner.
#[derive(Clone, Debug, Default)]
struct Ask {
    item: String,
    number: u32,
    title: String,
    question: ItemQuestion,
    /// The newest answer of the owner's on the item, and the newest question the bot closed itself (event ids).
    answered: u64,
    decided: u64,
    snoozed: bool,
}

impl Ask {
    fn of(item: &ItemRecord, now: f64) -> Option<Ask> {
        let question = item.question.clone().filter(|question| question.id > 0)?;
        let (answered, decided) = item.questions_closed();
        (item.status == "needs_you").then(|| Ask {
            item: item.id.clone(),
            number: item.number,
            title: item.title.clone(),
            question,
            answered,
            decided,
            snoozed: item.snoozed(now),
        })
    }

    /// The same of a paired host's row: a feed's summary, or an older host's whole item with its events. A summary
    /// without `answeredLast` says nothing of either, so a later question of that item stays with the owner.
    fn of_row(row: &Value, now: f64) -> Option<Ask> {
        if row["status"] != "needs_you" {
            return None;
        }
        let question: ItemQuestion = serde_json::from_value(row["question"].clone()).ok()?;
        let newest = |told: &str, kinds: &[&str]| {
            let events = row["events"].as_array().into_iter().flatten();
            let closed = events.filter(|event| kinds.iter().any(|kind| event["kind"] == *kind));
            let newest = closed.filter_map(|event| event["id"].as_u64()).max();
            row[told].as_u64().or(newest).unwrap_or(0)
        };
        Some(Ask {
            item: row["id"].as_str()?.to_owned(),
            number: row["number"].as_u64()?.try_into().ok()?,
            title: row["title"].as_str()?.to_owned(),
            answered: newest("answeredLast", &["answered"]),
            decided: newest("decidedLast", &["withdrawn", "self_decided"]),
            snoozed: row["snoozedUntil"]
                .as_str()
                .and_then(parse_iso)
                .is_some_and(|until| until > now),
            question,
        })
        .filter(|ask| ask.question.id > 0)
    }

    /// The post: which item and question, then the question with every choice and the one recommended.
    fn text(&self) -> String {
        let asked = &self.question;
        let words = if asked.decisions.is_empty() {
            let one = ItemDecision {
                question: asked.text.clone(),
                options: asked.options.clone(),
                recommended: asked.recommended,
                ..Default::default()
            };
            ask_words("", &[one])
        } else {
            ask_words(&asked.text, &asked.decisions)
        };
        let whole = format!(
            "needs_you #{} “{}” (question {})\n\n{words}",
            self.number, self.title, asked.id
        );
        match whole.char_indices().nth(POST_MAX - 1) {
            Some((cut, last)) if cut + last.len_utf8() < whole.len() => {
                format!("{}…", &whole[..cut])
            }
            _ => whole,
        }
    }
}

fn post_id(item: &str, question: u64) -> String {
    format!("review-{item}-{question}")
}

/// A member, whether it works now (its computer is there, it is not paused), whether the leader takes messages from its
/// computer, and its open questions; None: its computer cannot say.
struct Asking {
    member: Member,
    ready: bool,
    taken: bool,
    asks: Option<Vec<Ask>>,
}

/// What a post that brings a member's question says now.
pub(super) enum ReviewState {
    /// It still waits, or the post brings none.
    Open,
    /// It was answered, closed or replaced since, or its bot is gone.
    Over,
    /// Its bot's computer is away, or was not read since it came back.
    Unheard,
}

/// Whether the leader had the question `question` of `item` and asked the member nothing: it left it to the owner.
fn left_to_owner(room: &RoomRecord, bot: &str, item: &str, question: u64) -> bool {
    let id = post_id(item, question);
    let Some(post) = room.messages.iter().find(|message| message.id == id) else {
        return false;
    };
    let mut turns = post.turns.iter();
    turns.any(|turn| turn.delivered && matches!(turn.state.as_str(), "replied" | "passed"))
        && !room.chain_calls(post.root).any(|(_, to)| to == bot)
}

/// Whether the leader gets this new question of an item, by those it had of the item before.
fn goes_to_leader(room: &RoomRecord, bot: &str, had: &ItemReviews, ask: &Ask) -> bool {
    let Some(&before) = had.sent.last() else {
        return true;
    };
    if ask.answered > before {
        return true;
    }
    let in_a_row = had.sent.iter().filter(|sent| **sent > ask.answered).count();
    ask.decided > before && in_a_row < IN_A_ROW && !left_to_owner(room, bot, &ask.item, before)
}

/// Notes in `room` what each member asks now, and gives the question that goes to the leader `lead` (`ready`: it works
/// now) next. `elsewhere`: whether another group's leader had a question.
fn next_review<'a>(
    room: &mut RoomRecord,
    lead: Option<(&str, bool)>,
    asking: &'a [Asking],
    elsewhere: impl Fn(&str, &Ask) -> bool,
) -> Option<(&'a Member, &'a Ask)> {
    let mut free = lead.is_some_and(|(_, ready)| ready)
        && !room
            .open_turns(None)
            .any(|(message, _)| message.review.is_some());
    let mut next = None;
    let lead = lead.map_or("", |(lead, _)| lead);
    // Also for a member whose computer is away: it is new to whoever leads once it is heard, even the same bot again.
    for had in room.reviews.values_mut().filter(|had| had.lead != lead) {
        had.lead.clear();
    }
    for Asking {
        member,
        ready,
        taken,
        asks,
    } in asking
    {
        let Some(asks) = asks else { continue };
        let bot = member.id.as_str();
        let mut known = room.reviews.get(bot).cloned().unwrap_or_default();
        let owners = known.lead.is_empty() || lead == bot || !taken;
        lead.clone_into(&mut known.lead);
        let mut asks: Vec<&Ask> = asks.iter().collect();
        asks.sort_by_key(|ask| ask.question.id);
        for ask in asks {
            let had = known.items.get(&ask.item).cloned().unwrap_or_default();
            let question = ask.question.id;
            if question <= had.last || !(owners || (free && *ready && !ask.snoozed)) {
                continue;
            }
            let goes = !owners && !elsewhere(bot, ask) && goes_to_leader(room, bot, &had, ask);
            let now = known.items.entry(ask.item.clone()).or_default();
            now.last = question;
            if goes {
                now.sent.push(question);
                next = Some((member, ask));
                free = false;
            }
        }
        room.reviews.insert(bot.to_owned(), known);
    }
    next
}

/// What the question of `post` tells `bot` when it is about a member's question to the owner: the leader how far it may
/// decide, the member what to do with the decision. It goes with the words themselves, so a paired host of any version
/// tells its bot the same.
pub(super) fn review_words(room: &RoomRecord, post: &RoomMessage, bot: &Member) -> Option<String> {
    if let Some(review) = &post.review {
        let (name, number, question) = (&post.name, review.number, review.question);
        return Some(format!(
            "{name} asks the owner this on its item #{number} (question {question}). Momo brings it to you first, once; \
             the owner has not answered it.\n\
             - A choice about the work that a leader can make (the project's rules, a technical trade-off, what comes \
             first): decide it now. Answer @{name} with item #{number}, question {question}, your choice and why, so \
             that it goes on at once.\n\
             - A choice only the owner can make ({OWNERS}): decide nothing and write no @name. Sum it up for the owner \
             in a few lines with the option you recommend. It stays open for the owner and does not come back to you."
        ));
    }
    let asked = room.messages.iter().find(|root| root.seq == post.root)?;
    let review = asked.review.as_ref()?;
    let led = asked.turns.iter().any(|turn| turn.bot == post.author);
    if asked.author != bot.id || !led {
        return None;
    }
    let (lead, number, question) = (&post.name, review.number, review.question);
    Some(format!(
        "This is about your question {question} to the owner on item #{number}.\n\
         - {lead} settled it and it is a choice about the work: close it now with momo_item self_decide (item \
         {number}, question {question}, a note that names {lead} and the reason), or withdraw when it no longer applies. \
         Then go on with the work it held back in this same turn. The owner did not answer it: never say so.\n\
         - It takes the owner ({OWNERS}): leave it needs_you, whatever {lead} says.\n\
         - It is closed or another question by now: the item as it stands counts, not this answer."
    ))
}

impl AgentControl {
    /// Brings each group's leader the next question of a member to the owner. Every pass, change of an item and word
    /// from a paired computer may call it: what was dealt with is never dealt with again.
    pub(super) fn review_questions(&self) {
        let rooms = self.rooms().all().to_vec();
        if rooms.is_empty() {
            return;
        }
        let now = self.now();
        let own: Vec<(String, Ask)> = {
            let items = self.items();
            let asks = items.visible(now);
            asks.filter_map(|item| Some((item.bot.clone(), Ask::of(item, now)?)))
                .collect()
        };
        for room in &rooms {
            if self.room_writable(&room.id).is_err() {
                continue;
            }
            let mut asking: Vec<Asking> = self
                .room_members_of(room)
                .into_iter()
                .map(|member| self.asking(member, &own, now))
                .collect();
            let ids: Vec<&str> = asking.iter().map(|one| one.member.id.as_str()).collect();
            let lead = leader(&room.reply_mode, &ids);
            if let Some(lead) = lead.map(|at| asking[at].member.clone()) {
                for one in &mut asking {
                    one.taken = one.member.device.as_ref().is_none_or(|device| {
                        self.takes_all(slice::from_ref(&lead), device, device)
                            .is_ok()
                    });
                }
            }
            let lead = lead.map(|at| &asking[at]);
            let posted = {
                let mut rooms = self.rooms();
                // Changed meanwhile: that change looks again.
                let Some(mut record) = rooms.find(&room.id).cloned().filter(|record| {
                    record.members == room.members && record.reply_mode == room.reply_mode
                }) else {
                    continue;
                };
                let next = next_review(
                    &mut record,
                    lead.map(|lead| (lead.member.id.as_str(), lead.ready)),
                    &asking,
                    |bot, ask| {
                        let mut others = rooms.all().iter().filter(|other| other.id != room.id);
                        others.any(|other| {
                            let had = other
                                .reviews
                                .get(bot)
                                .and_then(|had| had.items.get(&ask.item));
                            had.is_some_and(|had| had.sent.contains(&ask.question.id))
                        })
                    },
                );
                let posted = next.zip(lead).map(|((member, ask), lead)| {
                    let at = iso(now.max(0.0) as u64);
                    record.post(RoomMessage {
                        id: post_id(&ask.item, ask.question.id),
                        author: member.id.clone(),
                        name: member.name.clone(),
                        text: ask.text(),
                        turns: vec![turn_of(&lead.member, &at)],
                        review: Some(RoomReview {
                            item: ask.item.clone(),
                            number: ask.number,
                            question: ask.question.id,
                        }),
                        at,
                        ..RoomMessage::default()
                    });
                    &lead.member
                });
                if rooms
                    .find(&room.id)
                    .is_some_and(|old| old.reviews != record.reviews)
                {
                    // The post and that it went are one write.
                    rooms.change(&room.id, |old| *old = record);
                }
                posted
            };
            if let Some(lead) = posted {
                self.room_ask_all(&room.id, slice::from_ref(lead));
                self.bots_changed();
            }
        }
    }

    fn asking(&self, member: Member, own: &[(String, Ask)], now: f64) -> Asking {
        let Some(device) = &member.device else {
            let mine = own.iter().filter(|(bot, _)| *bot == member.id);
            let ready = self.bots().find(&member.id).is_some_and(|bot| !bot.paused);
            return Asking {
                asks: Some(mine.map(|(_, ask)| ask.clone()).collect()),
                ready,
                taken: true,
                member,
            };
        };
        let across = self.across();
        let online = across.copies.host(device).is_some_and(|host| host.online);
        let paused = across
            .copies
            .bot(&member.id)
            .is_none_or(|(_, bot)| bot["paused"] == true);
        let rows = across.copies.open_items(device, &member.id);
        let asks = rows.map(|rows| {
            rows.iter()
                .filter_map(|row| Ask::of_row(row, now))
                .collect()
        });
        drop(across);
        Asking {
            member,
            ready: online && !paused,
            taken: true,
            asks,
        }
    }

    /// The member's question the post `seq` brings, and that member's id.
    fn review_of(&self, room_id: &str, seq: u64) -> Option<(String, RoomReview)> {
        let rooms = self.rooms();
        let mut posts = rooms.find(room_id)?.messages.iter();
        let post = posts.find(|message| message.seq == seq)?;
        Some((post.author.clone(), post.review.clone()?))
    }

    pub(super) fn review_state(&self, room_id: &str, seq: u64) -> ReviewState {
        let Some((bot, review)) = self.review_of(room_id, seq) else {
            return ReviewState::Open;
        };
        let state = |open| {
            if open {
                ReviewState::Open
            } else {
                ReviewState::Over
            }
        };
        if self.bots().find(&bot).is_some() {
            let items = self.items();
            let asked = items
                .get(&review.item)
                .and_then(|item| item.question.as_ref());
            return state(asked.is_some_and(|asked| asked.id == review.question));
        }
        let across = self.across();
        let Some((device, _)) = across.copies.bot(&bot) else {
            return ReviewState::Over;
        };
        let Some(rows) = across.copies.open_items(&device, &bot) else {
            return ReviewState::Unheard;
        };
        state(rows.iter().any(|row| {
            row["id"] == review.item.as_str() && row["question"]["id"] == review.question
        }))
    }

    /// The bot of a paired computer whose post `seq` asks `asked` on its own (`RoomTurn.admit`).
    fn asked_by_itself(&self, room_id: &str, seq: u64, asked: &str) -> Option<String> {
        let rooms = self.rooms();
        let mut posts = rooms.find(room_id)?.messages.iter();
        let post = posts.find(|message| message.seq == seq)?;
        let mut turns = post.turns.iter();
        turns
            .any(|turn| turn.bot == asked && turn.admit)
            .then(|| post.author.clone())
    }

    /// Refuses to ask `member` about the post `seq` when that brings it a question of a paired computer's bot, or a post
    /// that bot asks it by on its own, and a post from that computer would be refused: the member takes no messages from
    /// it, or it has no request left today. A member on another computer is charged there.
    pub(super) async fn asked_admitted(&self, room_id: &str, seq: u64, member: &Member) -> R<()> {
        let (bot, item, question) = if let Some((bot, review)) = self.review_of(room_id, seq) {
            (bot, review.item, review.question)
        } else if let Some(bot) = self.asked_by_itself(room_id, seq, &member.id) {
            (bot, format!("post:{}", member.id), seq)
        } else {
            return Ok(());
        };
        if self.bots().find(&bot).is_some() {
            return Ok(());
        }
        let from = {
            let across = self.across();
            across.copies.bot(&bot).map(|(device, _)| {
                let host = across.copies.host(&device);
                let name = host.map_or_else(|| device.clone(), |host| host.name.clone());
                (device, name)
            })
        };
        let Some((device, name)) = from else {
            return fail("The bot that asks is on no computer paired with this one.");
        };
        self.takes_all(slice::from_ref(member), &device, &name)?;
        if member.device.is_some() {
            return Ok(());
        }
        let charge = self.host.review_charge(&device, room_id, &item, question);
        match charge.await? {
            Some(why) => fail(format!("{name}: {why}")),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agentctl::journal::rooms::MemberReviews;

    fn asking(question: u64, answered: u64, decided: u64) -> [Asking; 1] {
        let ask = Ask {
            item: "i".into(),
            question: ItemQuestion {
                id: question,
                ..ItemQuestion::default()
            },
            answered,
            decided,
            ..Ask::default()
        };
        [Asking {
            member: Member {
                id: "bo".into(),
                name: "Bo".into(),
                device: None,
                offline: false,
                role: None,
                access: String::new(),
            },
            ready: true,
            taken: true,
            asks: Some(vec![ask]),
        }]
    }

    fn led_by(lead: &str) -> MemberReviews {
        MemberReviews {
            lead: lead.into(),
            ..MemberReviews::default()
        }
    }

    #[test]
    fn two_bots_that_keep_deciding_and_asking_anew_come_to_the_owner() {
        let mut room = RoomRecord::default();
        room.reviews.insert("bo".into(), led_by("ada"));
        let mut goes = |question, answered, decided| {
            let asking = asking(question, answered, decided);
            let next = next_review(&mut room, Some(("ada", true)), &asking, |_, _| false);
            next.is_some()
        };
        // Each is closed (`+ 1`) before the next is asked.
        assert!(goes(10, 0, 0) && goes(20, 0, 11) && goes(30, 0, 21));
        assert!(!goes(40, 0, 31), "the fourth in a row");
        assert!(goes(50, 45, 41), "the owner answered");
        assert!(!goes(50, 45, 41), "the same again");
        assert!(!goes(20, 45, 41), "an older copy's");
    }

    #[test]
    fn a_question_another_groups_leader_had_does_not_go_to_a_second() {
        let mut room = RoomRecord::default();
        room.reviews.insert("bo".into(), led_by("ada"));
        let asking = asking(10, 0, 0);
        assert!(next_review(&mut room, Some(("ada", true)), &asking, |_, _| true).is_none());
        assert_eq!(room.reviews["bo"].items["i"].last, 10);
    }

    #[test]
    fn a_paired_row_reads_as_the_item_it_is_of() {
        let question = serde_json::json!({ "text": "Which?", "options": ["A"], "id": 9 });
        let mut row = serde_json::json!({
            "id": "i", "number": 2, "title": "T", "status": "needs_you", "question": question,
            "answeredLast": 3, "decidedLast": 5,
        });
        let read = |row: &Value| Ask::of_row(row, 0.0).map(|ask| (ask.answered, ask.decided));
        assert_eq!(read(&row), Some((3, 5)));
        // An older host's feed says neither; its whole item has the events.
        for key in ["answeredLast", "decidedLast"] {
            row.as_object_mut().unwrap().remove(key);
        }
        assert_eq!(read(&row), Some((0, 0)));
        row["events"] = serde_json::json!([
            { "id": 2, "kind": "answered" }, { "id": 4, "kind": "withdrawn" }, { "id": 9, "kind": "asked" },
        ]);
        assert_eq!(read(&row), Some((2, 4)));
        row["status"] = "working".into();
        assert_eq!(read(&row), None);
    }
}
