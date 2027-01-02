//! Bot groups and their rooms (`src/shared/bots.ts` `Room`; Orca's bot groups, `bot-group-schema.ts`, re-implemented):
//! a named set of bots and the one room they talk in with the owner. Kept in `<userData>/rooms.json` beside the items
//! (mode 0o600, one atomic JSON array assembled from cached rooms and posts); a room keeps its newest
//! `MESSAGES_KEPT` posts.
//!
//! A post records which members it asked to reply (`turns`) and how each one went. A member answers in a chat of its
//! own for this room (`threads`), never its home chat; `seen` says up to which post that chat has been shown the room.
//!
//! A member's question to the owner goes to the group's leader first, as a post of that member (`review`). `reviews` says
//! which questions the room has dealt with, in the same record as the posts: one write holds both, so none goes twice.
//!
//! The files of the owner's posts lie in `<userData>/room-files/<room>/<uuid>/<name>`, out of the upload store, whose
//! files last a day; each goes with its post.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::{Deref, DerefMut};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, OnceLock};

use serde::{Deserialize, Serialize, Serializer};
use serde_json::Value;
use serde_json::value::RawValue;

use super::write_text;
use crate::fs::disk;

mod transfer;
pub use transfer::RoomTransfer;

/// Posts a room keeps.
pub const MESSAGES_KEPT: usize = 200;
/// Files one post carries, at most.
pub const FILES_MAX: usize = 20;
/// The folder of the posts' files, beside `rooms.json`.
pub const FILES_FOLDER: &str = "room-files";
/// Members a group holds, at most (Orca's `BotGroupCreate.botIds`).
pub const MEMBERS_MAX: usize = 32;
/// Only a recent, explicitly open question may start work after a restart or a lost link.
const RECOVERY_MS: f64 = 60.0 * 60_000.0;
/// The reports one question brings along, at most: its mail reaches the chat whole.
const BUNDLE_BYTES: usize = 16 * 1024;
pub const TOO_OLD: &str = "This request is too old to resume. Ask again.";

pub(crate) fn recent_request(at: f64, now: f64) -> bool {
    (0.0..=RECOVERY_MS).contains(&(now - at))
}

/// Prose recorded with a question's pending cards. Kept private until the reply is posted.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RoomLayout {
    pub text: String,
    pub offsets: Vec<usize>,
}

impl RoomLayout {
    pub fn is_empty(&self) -> bool {
        self.offsets.is_empty()
    }
}

/// A private delivery receipt. Never keep the skipped words or accept an explanation from a peer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Omission {
    QuietMarker,
    ExplicitPost,
    Unavailable,
    Paired,
    Interrupted,
}

/// Captured from a group's own chat, never inferred from bot membership or a tool argument.
/// The host is relative to the computer running the bot. None means this computer.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupOrigin {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    pub room: String,
    pub bot: String,
    pub seq: u64,
    #[serde(default)]
    pub created_at: String,
}

/// One member asked to reply to a post.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RoomTurn {
    /// The bot's id.
    pub bot: String,
    /// Its name when it was asked.
    pub name: String,
    /// `asked`, `replied`, `passed` (nothing to add), `stopped` or `failed`.
    pub state: String,
    pub at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The question reached its chat; until then an `asked` turn waits (for its earlier turn, or a relaunch).
    #[serde(skip_serializing_if = "is_false")]
    pub delivered: bool,
    /// It posted with `momo_room` in this turn, so its final words are not posted again.
    #[serde(skip_serializing_if = "is_false")]
    pub posted: bool,
    /// An internal question, carrying only a receipt. Its input stays on the bot's computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub followup: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub omission: Option<Omission>,
    /// A successful call can precede the answer, or a restart. Never sent in a group snapshot.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pending_ui: Vec<Value>,
    #[serde(skip_serializing_if = "RoomLayout::is_empty")]
    pub pending_layout: RoomLayout,
    /// Handed off to a chat or a paired host. A quit here must not turn this into a new question.
    #[serde(skip_serializing_if = "is_false")]
    pub awaiting_receipt: bool,
    /// One automatic attempt, including across a second relaunch.
    #[serde(skip_serializing_if = "is_false")]
    pub retried: bool,
    /// A deliberate retry of a failed start has its own stable receipt. Never revive a closed turn on load.
    #[serde(skip_serializing_if = "is_false")]
    pub owner_retry: bool,
    /// Computed only on the public copy. The host verifies its own journal before accepting a retry.
    #[serde(skip_serializing_if = "is_false")]
    pub retryable: bool,
    /// Only this launch: the original chat or the paired host may still be coming back.
    #[serde(skip)]
    pub restored: bool,
    /// A new question addressed to a host known to be offline fails at once. Pending work waits for the link.
    #[serde(skip)]
    pub offline: bool,
    /// A paired computer's bot asked on its own: by itself (a report to the leader), or by a post outside its turn. It is
    /// asked only as a post from that computer would be (`asked_admitted`).
    #[serde(skip_serializing_if = "is_false")]
    pub admit: bool,
    /// A member's post that asked nobody and says it is finished, brought to the leader by itself. Those that pile up go
    /// in as one question.
    #[serde(skip_serializing_if = "is_false")]
    pub report: bool,
    /// The `seq` of the post whose question brings this report along: it ends with that one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub carried_by: Option<u64>,
    /// Members this turn handed to, in all its posts.
    #[serde(skip_serializing_if = "is_zero")]
    pub handed: u32,
}

impl RoomTurn {
    /// A former host could record the question as delivered before its adapter rejected
    /// the session spec. Never replay a provider failure or a turn with evidence of work.
    pub fn can_retry_start(&self) -> bool {
        self.state == "failed"
            && !self.owner_retry
            && !self.posted
            && self.handed == 0
            && !self.awaiting_receipt
            && self.pending_ui.is_empty()
            && self.error.as_deref().is_some_and(|error| {
                error.contains("invalid session spec: account `")
                    && error.contains("verification failed: account `")
                    && error.contains("is not registered")
                    || !self.delivered
                        && (error.contains("This session's tab is gone.")
                            || error.starts_with("[needs_account]")
                            || error.starts_with("[needs_auth]"))
            })
    }

    pub fn clear_pending_ui(&mut self) {
        self.pending_ui.clear();
        self.pending_layout = RoomLayout::default();
    }

    pub fn open(&self) -> bool {
        self.state == "asked"
    }

    /// A launch that missed the receipt must first observe the original chat or ask its host.
    pub fn with_member(&self) -> bool {
        self.delivered || self.posted || self.restored && self.awaiting_receipt
    }

    pub fn recent(&self, now: f64) -> bool {
        self.at.as_bytes().get(4) == Some(&b'-')
            && crate::clock::parse_iso(&self.at).is_some_and(|at| recent_request(at, now))
    }
}

fn is_false(value: &bool) -> bool {
    !value
}

fn is_zero(value: &u32) -> bool {
    *value == 0
}

/// A file of a post.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RoomFile {
    pub name: String,
    /// `<room>/<uuid>/<name>` in the files' folder, whatever the computer's own separator is.
    pub path: String,
    pub mime_type: String,
    pub size: u64,
}

impl RoomFile {
    /// Where it lies under `root`; None for a path of any other shape.
    pub fn at(&self, root: &Path) -> Option<PathBuf> {
        let relative = Path::new(&self.path);
        let parts = relative.components();
        (parts.clone().count() == 3 && parts.into_iter().all(|p| matches!(p, Component::Normal(_))))
            .then(|| root.join(relative.components().collect::<PathBuf>()))
    }
}

/// Private delivery data on the computer holding the group. Unlike an owner upload,
/// these paths are never relative to room-files and never belong to the room's sweeper.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemberFiles {
    pub paths: Vec<String>,
    pub sender: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<String>,
    /// A remote caller tab held by the room host. The pool pins this sender
    /// to both the authenticated device and its original conversation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept_sender: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<OwnerFolders>,
    #[serde(
        default,
        skip_serializing_if = "momo_remote::remote::attachments::Omissions::is_empty"
    )]
    pub omitted: momo_remote::remote::attachments::Omissions,
    pub request: String,
    /// A queued question cannot follow a bot to a different computer.
    pub targets: BTreeMap<String, Option<String>>,
}

/// Local selections keep their directory identities. A copy keeps its transfer
/// id and must still be in the receiving store when a queued question is sent.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OwnerFolders {
    pub plan: String,
    pub copied: bool,
    pub proofs: Vec<String>,
}

/// An external direct message shown to the owner only. No session, device or other room identity.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RoomRelay {
    pub direction: RelayDirection,
    pub peer: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RelayDirection {
    Incoming,
    Outgoing,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RoomMessage {
    pub id: String,
    /// Per room, from 1.
    pub seq: u64,
    pub at: String,
    /// `owner`, or the bot's id.
    pub author: String,
    /// The bot's name when it posted; empty for the owner.
    pub name: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relay: Option<RoomRelay>,
    /// Successful momo_ui calls in this reply, in transcript order. Replaying one post is self-contained.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ui_messages: Vec<Value>,
    /// UTF-16 offsets in `text`, one per envelope. Absent on old posts, which put all cards last.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ui_offsets: Vec<usize>,
    /// Pictures stored under room-files, addressed by relative paths in the card.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ui_files: Vec<RoomFile>,
    #[serde(skip_serializing_if = "is_false")]
    pub ui_in_room: bool,
    /// An independent post, not the automatic replay that can change at the end of a turn.
    #[serde(skip_serializing_if = "is_false")]
    pub direct_ui: bool,
    /// The files the owner attached.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<RoomFile>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub member_files: Option<MemberFiles>,
    /// The members this post asked to reply.
    pub turns: Vec<RoomTurn>,
    /// Replies from the owner's post to this one; `rules::rooms::Chain` ends the chain by it.
    pub hops: u32,
    /// The `seq` of the post its chain began with (its own for the owner's); 0 on a post from before chains.
    #[serde(skip_serializing_if = "is_none_seq")]
    pub root: u64,
    /// The member's question to the owner that this post brings to the leader (`work/room_reviews.rs`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review: Option<RoomReview>,
}

impl RoomMessage {
    pub fn room_files(&self) -> impl Iterator<Item = &RoomFile> {
        self.attachments.iter().chain(&self.ui_files)
    }
}

/// Cloning a room for an async operation shares its history. Editing a turn or filling
/// in late cards detaches just that post. Neither id nor seq changes on such edits.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(from = "Vec<RoomMessage>")]
pub struct RoomMessages(Arc<Vec<Post>>);

impl From<Vec<RoomMessage>> for RoomMessages {
    fn from(messages: Vec<RoomMessage>) -> Self {
        Self(Arc::new(messages.into_iter().map(Post::from).collect()))
    }
}

impl Deref for RoomMessages {
    type Target = Vec<Post>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for RoomMessages {
    fn deref_mut(&mut self) -> &mut Self::Target {
        Arc::make_mut(&mut self.0)
    }
}

impl RoomMessages {
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &RoomMessage> + ExactSizeIterator {
        self.0.iter().map(Deref::deref)
    }

    pub fn last(&self) -> Option<&RoomMessage> {
        self.0.last().map(Deref::deref)
    }

    pub(crate) fn posts(&self) -> &[Post] {
        &self.0
    }
}

impl Serialize for RoomMessages {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.iter())
    }
}

/// One immutable version of a post, including its private recovery data. The public
/// copy is built separately, and only when a page actually needs that post.
#[derive(Clone, Debug)]
pub struct Post(Arc<PostVersion>);

#[derive(Debug, Default)]
struct PostVersion {
    message: RoomMessage,
    json: OnceLock<Result<Box<RawValue>, String>>,
    visible: OnceLock<bool>,
    public: OnceLock<Value>,
    bytes: OnceLock<usize>,
}

impl From<RoomMessage> for Post {
    fn from(message: RoomMessage) -> Self {
        Self(Arc::new(PostVersion {
            message,
            ..Default::default()
        }))
    }
}

impl PartialEq for Post {
    fn eq(&self, other: &Self) -> bool {
        self.0.message == other.0.message
    }
}

impl Deref for Post {
    type Target = RoomMessage;

    fn deref(&self) -> &RoomMessage {
        &self.0.message
    }
}

impl DerefMut for Post {
    fn deref_mut(&mut self) -> &mut RoomMessage {
        if let Some(version) = Arc::get_mut(&mut self.0) {
            version.json.take();
            version.visible.take();
            version.public.take();
            version.bytes.take();
        } else {
            *self = Self::from(self.0.message.clone());
        }
        &mut Arc::get_mut(&mut self.0).expect("exclusive post").message
    }
}

impl Serialize for Post {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0.json.get() {
            Some(Ok(json)) => json.serialize(serializer),
            Some(Err(error)) => Err(serde::ser::Error::custom(error)),
            // A paired host's record can go straight to a page without a journal.
            None => self.0.message.serialize(serializer),
        }
    }
}

impl Post {
    fn cache_json(&self) {
        self.0.json.get_or_init(|| {
            #[cfg(test)]
            POST_ENCODINGS.set(POST_ENCODINGS.get() + 1);
            serde_json::value::to_raw_value(&self.0.message).map_err(|e| e.to_string())
        });
    }

    pub(crate) fn visible(&self, show: fn(&RoomMessage) -> bool) -> bool {
        *self.0.visible.get_or_init(|| show(self))
    }

    fn public_message(&self) -> Cow<'_, RoomMessage> {
        if self.member_files.is_some()
            || !self.ui_files.is_empty()
            || self.direct_ui
            || self.turns.iter().any(|turn| {
                !turn.pending_ui.is_empty()
                    || !turn.pending_layout.is_empty()
                    || turn.omission.is_some()
                    || turn.can_retry_start()
                    || turn.error.as_deref().is_some_and(|e| e.contains("acc_"))
            })
        {
            let mut shown = self.0.message.clone();
            shown.member_files = None;
            shown.ui_files.clear();
            shown.direct_ui = false;
            for turn in &mut shown.turns {
                turn.retryable = shown.review.is_none() && turn.can_retry_start();
                turn.omission = None;
                if turn.error.as_deref().is_some_and(|e| e.contains("acc_")) {
                    turn.error = Some(crate::agentctl::service::text::NEEDS_ACCOUNT.into());
                }
                turn.clear_pending_ui();
            }
            Cow::Owned(shown)
        } else {
            Cow::Borrowed(&self.0.message)
        }
    }

    pub(crate) fn public(&self) -> &Value {
        self.0.public.get_or_init(|| {
            #[cfg(test)]
            POST_VIEWS.set(POST_VIEWS.get() + 1);
            serde_json::to_value(self.public_message()).expect("public room post")
        })
    }

    /// The link counts compact JSON bytes, excluding the journal's recovery fields.
    pub(crate) fn public_bytes(&self) -> usize {
        *self.0.bytes.get_or_init(|| {
            #[cfg(test)]
            POST_SIZES.set(POST_SIZES.get() + 1);
            let shown = self.public_message();
            if matches!(shown, Cow::Borrowed(_))
                && let Some(Ok(raw)) = self.0.json.get()
            {
                return raw.get().len();
            }
            // After a restart there may be no cached journal encoding. Count bytes
            // without building strings or a Value for posts that won't fit the link.
            let mut bytes = ByteCount(0);
            serde_json::to_writer(&mut bytes, &shown).expect("public room post");
            bytes.0
        })
    }
}

struct ByteCount(usize);

impl std::io::Write for ByteCount {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 += buf.len();
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
thread_local! {
    pub(crate) static POST_ENCODINGS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(crate) static POST_VIEWS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(crate) static POST_SIZES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The question an item of the post's author waits on.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RoomReview {
    /// The item's id.
    pub item: String,
    pub number: u32,
    /// The question's id (`ItemQuestion.id`).
    pub question: u64,
}

/// What a room did with the questions of one item.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ItemReviews {
    /// The newest question it dealt with, whether or not the leader got it. Only a newer one is new.
    pub last: u64,
    /// Those the leader got, oldest first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sent: Vec<u64>,
}

/// What a room did with the questions of one member.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MemberReviews {
    /// The leader (bot id) the member's questions go to since its baseline. Empty: what it asks when it is heard next
    /// stays with the owner.
    pub lead: String,
    /// Per item id.
    pub items: BTreeMap<String, ItemReviews>,
}

fn is_none_seq(value: &u64) -> bool {
    *value == 0
}

/// A group. The hand-off limits an older Momo kept here (`maxHandoffDepth`, `maxHandoffsPerTurn`) are read over: the
/// loop guard follows the group's size.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RoomRecord {
    pub id: String,
    pub name: String,
    /// Its bots' ids.
    pub members: Vec<String>,
    /// Who replies to an owner's post that mentions nobody: `all`, `mentions` (nobody) or `bot:<id>` (the leader).
    pub reply_mode: String,
    pub created_at: String,
    pub messages: RoomMessages,
    /// The newest `seq` given.
    pub last_seq: u64,
    /// Per member (bot id): the newest post its chat for this room has been shown.
    pub seen: BTreeMap<String, u64>,
    /// Per member (bot id): the post it was asked last. An owner's post goes ahead of older ones, so this is not always
    /// the newest one that reached it.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub asked: BTreeMap<String, u64>,
    /// The newest post the owner has read, on whichever device; None in a file from before it was kept.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner_seen: Option<u64>,
    /// Per member (bot id): its chat for this room, made on its first question on the computer the bot is on.
    pub threads: BTreeMap<String, String>,
    /// Per member (bot id): its questions dealt with.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub reviews: BTreeMap<String, MemberReviews>,
}

impl RoomRecord {
    pub(crate) fn has_post(&self, id: &str) -> bool {
        self.messages.iter().any(|message| message.id == id)
    }

    /// Adds a post with the next `seq` (newest `MESSAGES_KEPT` kept); its `seq`.
    pub fn post(&mut self, mut message: RoomMessage) -> u64 {
        self.last_seq += 1;
        message.seq = self.last_seq;
        if message.root == 0 {
            message.root = message.seq;
        }
        if message.author == "owner" {
            // Whoever writes in the room has it open.
            self.owner_seen = Some(self.last_seq);
        }
        self.messages.push(message.into());
        let extra = self.messages.len().saturating_sub(MESSAGES_KEPT);
        self.messages.drain(..extra);
        self.last_seq
    }

    /// Whether the owner has not read up to the post `seq` yet.
    pub fn unread(&self, seq: u64) -> bool {
        let seq = seq.min(self.last_seq);
        self.owner_seen.is_none_or(|seen| seen < seq)
    }

    /// The owner read the room up to the post `seq`.
    pub fn read_to(&mut self, seq: u64) {
        if self.unread(seq) {
            self.owner_seen = Some(seq.min(self.last_seq));
        }
    }

    /// The files the question of `bot` on the post `seq` goes with: that post's own, and those of the owner's post its
    /// chain began with unless the bot was asked on that one too.
    pub fn question_files(&self, seq: u64, bot: &str) -> Vec<&RoomFile> {
        let at = |seq: u64| self.messages.iter().find(|message| message.seq == seq);
        let Some(post) = at(seq) else {
            return Vec::new();
        };
        let began = at(post.root).filter(|root| {
            let mut turns = root.turns.iter();
            root.seq != seq && !turns.any(|turn| turn.bot == bot && turn.delivered)
        });
        let began = began.into_iter().flat_map(|root| &root.attachments);
        post.attachments.iter().chain(began).collect()
    }

    /// The turns still open, newest post last; `bot`: only that member's.
    pub fn open_turns<'a>(
        &'a self,
        bot: Option<&'a str>,
    ) -> impl Iterator<Item = (&'a RoomMessage, &'a RoomTurn)> {
        self.messages.iter().flat_map(move |message| {
            message
                .turns
                .iter()
                .filter(move |turn| turn.open() && bot.is_none_or(|bot| turn.bot == bot))
                .map(move |turn| (message, turn))
        })
    }

    /// The question `bot` is asked next: the owner's oldest, else the oldest. A report that goes with another open
    /// question has none of its own.
    pub fn next_turn<'a>(&'a self, bot: &'a str) -> Option<(&'a RoomMessage, &'a RoomTurn)> {
        let waiting = || {
            self.open_turns(Some(bot))
                .filter(|(_, turn)| self.carrier(turn).is_none())
        };
        waiting()
            .find(|(message, _)| message.author == "owner")
            .or_else(|| waiting().next())
    }

    /// The open question that brings the report `turn` along.
    fn carrier(&self, turn: &RoomTurn) -> Option<u64> {
        turn.carried_by.filter(|seq| {
            self.open_turns(Some(&turn.bot))
                .any(|(message, _)| message.seq == *seq)
        })
    }

    /// The reports that wait for `bot` behind the report `seq` and can go in with it, up to the next question that
    /// needs an answer of its own. The answer hands on in the chain of `seq`, so only reports of that chain go along,
    /// or, like it, ones that began a chain in which nobody was called yet.
    pub fn reports_with(&self, bot: &str, seq: u64) -> Vec<u64> {
        let mut waiting = self
            .open_turns(Some(bot))
            .filter(|(message, _)| message.author != "owner");
        let Some((head, _)) = waiting.find(|(message, turn)| message.seq == seq && turn.report)
        else {
            return Vec::new();
        };
        let mut size = head.text.len();
        waiting
            .take_while(|(_, turn)| turn.report && !turn.with_member() && !turn.awaiting_receipt)
            .filter(|(message, turn)| {
                (message.root == head.root || message.hops == 0 && head.hops == 0)
                    && self.carrier(turn).is_none_or(|by| by == seq)
            })
            .map_while(|(message, _)| {
                size += message.text.len();
                (size <= BUNDLE_BYTES).then_some(message.seq)
            })
            .collect()
    }

    /// The question of `bot` on the post `seq` brings the reports `along`, and no others.
    pub fn carry(&mut self, bot: &str, seq: u64, along: &[u64]) {
        for message in self.messages.iter_mut() {
            let wanted = along.contains(&message.seq);
            let changes = |turn: &RoomTurn| {
                turn.bot == bot && turn.open() && (turn.carried_by == Some(seq)) != wanted
            };
            if message.turns.iter().any(changes) {
                for turn in message.turns.iter_mut().filter(|turn| changes(turn)) {
                    turn.carried_by = wanted.then_some(seq);
                }
            }
        }
    }

    /// The posts whose reports the question of `bot` on the post `seq` brings along.
    pub fn carried<'a>(
        &'a self,
        bot: &'a str,
        seq: u64,
    ) -> impl DoubleEndedIterator<Item = &'a RoomMessage> {
        self.messages.iter().filter(move |message| {
            let mut turns = message.turns.iter();
            turns.any(|turn| turn.bot == bot && turn.open() && turn.carried_by == Some(seq))
        })
    }

    /// The question of `bot` on the post `seq` ended as `state`. The reports it brought end with it once the bot was
    /// asked; else, or when its turn failed, each waits again for a question of its own.
    pub fn end_carried(&mut self, bot: &str, seq: u64, state: &str, reached: bool) {
        let brought =
            |turn: &RoomTurn| turn.bot == bot && turn.open() && turn.carried_by == Some(seq);
        for message in self.messages.iter_mut() {
            if !message.turns.iter().any(brought) {
                continue;
            }
            for turn in message.turns.iter_mut().filter(|turn| brought(turn)) {
                if reached && state != "failed" {
                    state.clone_into(&mut turn.state);
                    turn.delivered = true;
                } else {
                    turn.carried_by = None;
                }
            }
        }
    }

    pub fn open_turns_mut<'a>(
        &'a mut self,
        bot: Option<&'a str>,
    ) -> impl Iterator<Item = &'a mut RoomTurn> {
        let wanted = move |turn: &RoomTurn| turn.open() && bot.is_none_or(|bot| turn.bot == bot);
        self.messages
            .iter_mut()
            // Acquire mutable access only to posts whose turn will actually change.
            .filter(move |message| message.turns.iter().any(wanted))
            .flat_map(|message| message.turns.iter_mut())
            .filter(move |turn| wanted(turn))
    }

    /// The calls the bots made in the chain that began at `root`: who called whom, by id.
    pub fn chain_calls(&self, root: u64) -> impl Iterator<Item = (&str, &str)> {
        self.messages
            .iter()
            .filter(move |message| message.root == root && message.author != "owner")
            .flat_map(|message| {
                let turns = message.turns.iter().filter(|turn| turn.followup.is_none());
                turns.map(|turn| (message.author.as_str(), turn.bot.as_str()))
            })
    }

    /// Takes back the post `seq` that brings a member's question to the leader, which it never reached: the question is
    /// as good as new, unless another bot leads by now.
    pub fn take_back_review(&mut self, seq: u64) {
        let at = self.messages.iter().position(|post| {
            let mut turns = post.turns.iter();
            post.seq == seq && post.review.is_some() && turns.all(|t| t.open() && !t.delivered)
        });
        let Some(at) = at else {
            return;
        };
        let post = self.messages.remove(at);
        let asked = post.review.as_ref().expect("review post");
        if let Some(had) = self.reviews.get_mut(&post.author)
            && let Some(item) = had.items.get_mut(&asked.item)
        {
            item.sent.retain(|sent| *sent != asked.question);
            if item.last == asked.question && post.turns.iter().any(|turn| turn.bot == had.lead) {
                item.last -= 1;
            }
        }
    }

    /// Forgets what the room kept for a member that left; the group's leader falls to the first member left.
    pub fn drop_member(&mut self, bot: &str) {
        self.detach_member(bot);
        self.seen.remove(bot);
        self.asked.remove(bot);
        self.threads.remove(bot);
        self.reviews.remove(bot);
        for turn in self.open_turns_mut(Some(bot)) {
            turn.state = "stopped".to_owned();
            turn.awaiting_receipt = false;
            turn.clear_pending_ui();
        }
    }

    /// A reversible transfer changes the roster alone, after checking for open turns.
    fn detach_member(&mut self, bot: &str) {
        self.members.retain(|member| member != bot);
        if self.reply_mode == format!("bot:{bot}") {
            self.reply_mode = self
                .members
                .first()
                .map_or_else(|| "all".to_owned(), |first| format!("bot:{first}"));
        }
    }
}

/// A page gets no reviews. Its messages are filled after fitting the paired link, and
/// its roster and thread aliases depend on the current bots rather than this journal.
pub(crate) struct RoomSnapshot {
    pub(crate) header: RoomRecord,
    pub(crate) fields: Value,
    pub(crate) messages: RoomMessages,
}

#[derive(Default)]
struct RoomCache {
    json: OnceLock<Result<Box<RawValue>, String>>,
    snapshot: OnceLock<Arc<RoomSnapshot>>,
}

/// The rooms.
pub struct Rooms {
    file: Option<PathBuf>,
    rooms: Vec<RoomRecord>,
    transfers: transfer::Transfers,
    /// One per record, in journal order. Room ids from disk need not be unique.
    cache: Vec<RoomCache>,
    /// Rows we cannot interpret, at their original positions among the readable rooms.
    /// Never expose them to a page, normalize their JSON, or assume we know all their files.
    preserved: Vec<(usize, Box<RawValue>)>,
    /// Without a readable outer array even inserting a new group would replace unknown data.
    unreadable: bool,
}

impl Rooms {
    /// Loads `file` (None: memory only); a record without an id or a name is left out. A question an older Momo put in
    /// a home chat is not followed here: its turn reads stopped.
    pub fn new(file: Option<PathBuf>) -> Rooms {
        let clock = super::system_clock();
        Self::at(file, clock())
    }

    pub(crate) fn at(file: Option<PathBuf>, now: f64) -> Rooms {
        let rows = match file.as_deref().map(std::fs::read) {
            None => Ok(None),
            Some(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Some(result) => result.and_then(|bytes| {
                serde_json::from_slice::<Vec<Box<RawValue>>>(&bytes)
                    .map(Some)
                    .map_err(std::io::Error::other)
            }),
        };
        let unreadable = rows.is_err();
        let rows = rows.ok().flatten();
        let loaded = rows.is_some();
        let mut preserved = Vec::new();
        let mut closed = false;
        let mut rows = rows.unwrap_or_default();
        let transfers = transfer::Transfers::extract(&mut rows);
        let rooms: Vec<_> = rows
            .into_iter()
            .enumerate()
            .filter_map(|(index, raw)| {
                let room = serde_json::from_str::<RoomRecord>(raw.get())
                    .ok()
                    .filter(|room| !room.id.is_empty() && !room.name.is_empty());
                if room.is_none() {
                    preserved.push((index, raw));
                }
                room
            })
            .map(|mut room| {
                for message in room.messages.iter_mut() {
                    let root = message.root;
                    for turn in message.turns.iter_mut().filter(|turn| turn.open()) {
                        if root == 0 {
                            turn.state = "stopped".to_owned();
                        } else if turn.recent(now) {
                            turn.restored = true;
                            // A post proves acceptance even when it beat the receipt.
                            turn.delivered |= turn.posted;
                        } else if turn.posted {
                            turn.state = "replied".to_owned();
                        } else {
                            turn.state = "failed".to_owned();
                            turn.error = Some(TOO_OLD.to_owned());
                        }
                        if !turn.open() {
                            turn.awaiting_receipt = false;
                            turn.clear_pending_ui();
                            closed = true;
                        }
                    }
                }
                // What an older Momo kept counts as read: it never said otherwise.
                room.owner_seen.get_or_insert(room.last_seq);
                room
            })
            .collect();
        let rooms = Rooms {
            file,
            transfers,
            cache: rooms.iter().map(|_| RoomCache::default()).collect(),
            rooms,
            preserved,
            unreadable,
        };
        // A clock correction must not resurrect expired turns.
        if closed {
            rooms.save();
        }
        if loaded && rooms.preserved.is_empty() {
            rooms.sweep_files();
        }
        rooms
    }

    /// The folder of the posts' files; None without a file of its own.
    pub fn files(&self) -> Option<PathBuf> {
        Some(self.file.as_ref()?.with_file_name(FILES_FOLDER))
    }

    /// Removes the files no post names: those of a post a quit cut off. Nothing when the rooms could not be read.
    fn sweep_files(&self) {
        let Some(root) = self.files() else {
            return;
        };
        let entries = |dir: &Path| -> Vec<PathBuf> {
            let read = real_folder(dir).then(|| std::fs::read_dir(dir));
            let read = read.into_iter().flatten().flatten().flatten();
            read.map(|entry| entry.path())
                .filter(|path| real_folder(path))
                .collect()
        };
        let folders = entries(&root);
        if folders.is_empty() {
            return;
        }
        let named = self
            .rooms
            .iter()
            .chain(self.transfers.parked())
            .flat_map(|room| room.messages.iter());
        let kept: HashSet<PathBuf> = named
            .flat_map(RoomMessage::room_files)
            .filter_map(|file| Some(file.at(&root)?.parent()?.to_owned()))
            .collect();
        for room in folders {
            let uploads = entries(&room);
            let gone: Vec<&PathBuf> = uploads.iter().filter(|dir| !kept.contains(*dir)).collect();
            for dir in &gone {
                let _ = std::fs::remove_dir_all(dir);
            }
            if gone.len() == uploads.len() {
                // Empty by now, unless something lies in it that is not Momo's.
                let _ = std::fs::remove_dir(room);
            }
        }
    }

    /// Removes the files `before` named and the room does not any more.
    fn drop_files(&self, before: Vec<RoomFile>, room: Option<&RoomRecord>) {
        let Some(root) = self.files().filter(|_| !before.is_empty()) else {
            return;
        };
        let kept: HashSet<&str> = room
            .into_iter()
            .flat_map(|room| room.messages.iter())
            .flat_map(RoomMessage::room_files)
            .map(|file| file.path.as_str())
            .collect();
        for file in before
            .iter()
            .filter(|file| !kept.contains(file.path.as_str()))
        {
            let at = file.at(&root);
            let Some((folder, room)) = at
                .as_deref()
                .and_then(Path::parent)
                .and_then(|folder| Some((folder, folder.parent()?)))
            else {
                continue;
            };
            if [&root, room, folder].into_iter().all(real_folder) {
                let _ = std::fs::remove_dir_all(folder);
            }
        }
    }

    pub fn all(&self) -> &[RoomRecord] {
        &self.rooms
    }

    /// Pin each version before releasing the journal lock. No bot or paired-device
    /// lock is needed until the caller resolves the current names and threads.
    pub(crate) fn snapshots(&self) -> Vec<Arc<RoomSnapshot>> {
        self.rooms
            .iter()
            .zip(&self.cache)
            .map(|(room, cache)| {
                Arc::clone(cache.snapshot.get_or_init(|| {
                    let header = RoomRecord {
                        id: room.id.clone(),
                        name: room.name.clone(),
                        members: room.members.clone(),
                        reply_mode: room.reply_mode.clone(),
                        created_at: room.created_at.clone(),
                        last_seq: room.last_seq,
                        seen: room.seen.clone(),
                        asked: BTreeMap::new(),
                        owner_seen: room.owner_seen,
                        threads: room.threads.clone(),
                        reviews: BTreeMap::new(),
                        messages: RoomMessages::default(),
                    };
                    let fields = serde_json::to_value(&header).expect("room header");
                    Arc::new(RoomSnapshot {
                        header,
                        fields,
                        messages: room.messages.clone(),
                    })
                }))
            })
            .collect()
    }

    /// The room `key` names: its id, else its name in any case.
    pub fn find(&self, key: &str) -> Option<&RoomRecord> {
        let key = key.trim();
        self.rooms.iter().find(|room| room.id == key).or_else(|| {
            self.rooms
                .iter()
                .find(|room| room.name.to_lowercase() == key.to_lowercase())
        })
    }

    pub fn add(&mut self, room: RoomRecord) -> bool {
        if self.unreadable || self.transfers.reserved(&room.id) {
            return false;
        }
        self.rooms.push(room);
        self.cache.push(RoomCache::default());
        self.save();
        true
    }

    /// The last check and the append take one journal lock. Only a new post owns the
    /// questions it starts. None means that the room went away while taking uploads.
    pub(crate) fn post_once(&mut self, id: &str, message: RoomMessage) -> Option<bool> {
        if self.find(id)?.has_post(&message.id) {
            return Some(false);
        }
        self.change(id, |room| {
            room.post(message);
        })?;
        Some(true)
    }

    /// Changes the room `id` and saves; its record as it is now.
    pub fn change(
        &mut self,
        id: &str,
        change: impl FnOnce(&mut RoomRecord),
    ) -> Option<&RoomRecord> {
        let at = self.rooms.iter().position(|room| room.id == id)?;
        self.cache[at] = RoomCache::default();
        let room = &mut self.rooms[at];
        let before = (self.file.is_some() && self.preserved.is_empty()).then(|| files_of(room));
        change(room);
        let changed = &self.rooms[at];
        if self.save()
            && let Some(before) = before
        {
            self.drop_files(before, Some(changed));
        }
        Some(changed)
    }

    pub fn remove(&mut self, id: &str) -> Option<RoomRecord> {
        let at = self.rooms.iter().position(|room| room.id == id)?;
        let removed = self.rooms.remove(at);
        self.cache.remove(at);
        for (skipped, (index, _)) in self.preserved.iter_mut().enumerate() {
            if *index - skipped > at {
                *index -= 1;
            }
        }
        if self.save() && self.preserved.is_empty() {
            self.drop_files(files_of(&removed), None);
            if let Some(root) = self.files() {
                // Empty by now, unless a post was still coming in.
                let _ = std::fs::remove_dir(root.join(&removed.id));
            }
        }
        Some(removed)
    }

    /// The chats of `bot` moved with its folder: its room chats follow.
    pub fn move_threads(
        &mut self,
        bot: &str,
        moved: &HashMap<String, String>,
    ) -> Result<(), String> {
        let mut previous = Vec::new();
        for (index, room) in self.rooms.iter_mut().enumerate() {
            if let Some(thread) = room.threads.get_mut(bot)
                && let Some(new) = moved.get(thread).filter(|next| *next != thread)
            {
                self.cache[index] = RoomCache::default();
                previous.push((index, std::mem::replace(thread, new.clone())));
            }
        }
        if !previous.is_empty()
            && let Some(file) = &self.file
            && let Err(error) = self.encoded().and_then(|text| {
                crate::disk::saves::SAVES
                    .commit(file, text.as_bytes(), 0o600)
                    .map_err(|e| e.message)
            })
        {
            for (index, thread) in previous {
                self.rooms[index].threads.insert(bot.into(), thread);
                self.cache[index] = RoomCache::default();
            }
            return Err(error);
        }
        Ok(())
    }

    /// A deleted bot leaves every group it was in.
    pub fn remove_bot(&mut self, bot: &str) {
        let mut changed = false;
        for (room, cache) in self.rooms.iter_mut().zip(&mut self.cache) {
            if room.members.iter().any(|member| member == bot) {
                *cache = RoomCache::default();
                room.drop_member(bot);
                changed = true;
            }
        }
        if changed {
            self.save();
        }
    }

    /// Every writer, including a folder move, must put the original unreadable rows back.
    fn encoded(&self) -> Result<String, String> {
        if self.unreadable || self.rooms.len() != self.cache.len() {
            return Err("The group journal could not be read.".into());
        }
        let mut rows = Vec::with_capacity(self.rooms.len() + self.preserved.len());
        for (room, cache) in self.rooms.iter().zip(&self.cache) {
            let row = cache.json.get_or_init(|| {
                for post in room.messages.posts() {
                    post.cache_json();
                }
                serde_json::value::to_raw_value(room).map_err(|e| e.to_string())
            });
            rows.push(row.as_deref().map_err(Clone::clone)?);
        }
        for (index, raw) in &self.preserved {
            rows.insert(*index, raw);
        }
        let private = self.transfers.encoded()?;
        if let Some(row) = private.as_deref() {
            rows.push(row);
        }
        serde_json::to_string(&rows).map_err(|e| e.to_string())
    }

    /// Whether the file holds the rooms as they are now (or there is none).
    fn save(&self) -> bool {
        let Some(file) = &self.file else { return true };
        if let Err(error) = self
            .encoded()
            .and_then(|text| write_text(file, &text, Some(0o600)))
        {
            eprintln!("[rooms] not saved: {error}");
            return false;
        }
        true
    }
}

/// Whether `path` is a folder itself. A link (or a Windows junction) in the files' folder is none of Momo's: it is
/// neither followed nor removed, so nothing it leads to is ever deleted.
fn real_folder(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|info| info.is_dir() && !disk::linked(&info))
}

fn files_of(room: &RoomRecord) -> Vec<RoomFile> {
    let messages = room.messages.iter();
    messages
        .flat_map(|message| message.room_files().cloned())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_group_with_an_older_momos_limits_loads_whole() {
        let old = serde_json::json!({
            "id": "r", "name": "Team", "members": ["b1", "b2"], "replyMode": "bot:b2", "lastSeq": 1,
            "maxHandoffDepth": 0, "maxHandoffsPerTurn": 3,
            "messages": [{ "id": "m", "seq": 1, "author": "owner", "text": "hi", "root": 1, "turns": [] }],
        });
        let room: RoomRecord = serde_json::from_value(old).unwrap();
        assert_eq!((room.members.len(), room.messages.len()), (2, 1));
        assert_eq!(room.reply_mode, "bot:b2");
        // One without them, as it is written now, reads the same.
        let kept = serde_json::to_value(&room).unwrap();
        assert!(kept.get("maxHandoffDepth").is_none());
        assert!(kept["messages"][0].get("uiMessages").is_none());
        assert!(kept["messages"][0].get("uiOffsets").is_none());
        assert_eq!(serde_json::from_value::<RoomRecord>(kept).unwrap(), room);
    }
}
