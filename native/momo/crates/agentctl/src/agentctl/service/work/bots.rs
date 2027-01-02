//! Bots (`momo_bot`, the owner's `BotsRequest`; the owner's decision of 25 Nov 2026, Orca's local-first bot model,
//! control-tools.md › Bots, items and rooms): the registry, pause and resume, delete, automatic memory upkeep,
//! handing a session to a bot, a bot by name (`bot:<name>`) and the context each bot chat's omp is handed.
//!
//! V1 subscribers get `botsChanged {state}` or `botsShared {change}`. A paused bot's chats are in `Host::held`:
//! a report to one is kept in the mail outbox and handed over by the pass its resume runs.

use crate::relock::{Relock, RelockRw};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::super::AgentControl;
use super::super::fail::{Fail, R, fail};
use super::super::host::{Deadline, Host, HostState, for_session};
use super::super::resolve::{OpenOptions, journal_refs};
use super::super::sessions::native_history_ref;
use super::super::types::{
    BotArgs, ControlDevice, ControlTab, DeviceState, SendArgs, StoredSession, TabStatus,
};
use super::bot_files;
use super::bot_first_run::{ChatFacts, bot_command, first_run_home};
use super::bot_package;
use super::bots_share::Kind;
use super::items::item_store_error;
use super::room_asked::AwayAsk;
use super::room_model::{BOT_MODEL, own_coordinator, runs_on};
use super::room_runs::RoomAsk;
use super::rooms_shared::{is_room_action, takes_from};
use super::schedule::is_absolute;
use crate::agent::ResumeHandle;
use crate::agentctl::journal::attachments::sha256_hex;
use crate::agentctl::journal::bots::avatar::Avatar;
use crate::agentctl::journal::bots::{
    BotRecord, BotWorker, Bots, STALE_DAYS, WORKERS_KEPT, WorkerOrigin, host_mcp_of, specialty,
};
use crate::agentctl::journal::items::{Holders, ItemRecord, Items, STATUSES, parse_iso};
use crate::agentctl::journal::mail_outbox::{
    MailAnswer, OutboxMail, RedeliverDeps, Registration, redeliver_mail,
};
use crate::agentctl::journal::rooms::GroupOrigin;
use crate::agentctl::journal::session_fates::FateState;
use crate::agentctl::rules::child_watch::{Tell, WatchFacts};
use crate::agentctl::rules::mail::{
    Mail, MailDelivery, MailKind, REPORT_CONFLICT, delivery_for, mail_details, mail_text,
};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum BotView {
    Legacy,
    Local,
    Peer,
}

/// Only an explicit confirmation survives session management being switched off during a peer call.
#[derive(PartialEq)]
pub(super) enum BotConsent {
    Managed,
    Confirmed,
    Declined,
}

/// The longest bot name.
pub(super) const NAME_MAX: usize = 80;
/// What a bot chat's omp is given to take its context.
const CONTEXT_MS: u64 = 10_000;
/// The approval modes a bot's chats may start in (`APPROVAL_MODES` of `src/shared/tool-approval.ts`).
const APPROVAL_MODES: [&str; 4] = ["yolo", "write", "always-ask-cached", "always-ask"];
/// Projects whose skills a bot's chats load, at most.
const SKILL_PROJECTS_MAX: usize = 20;
/// The environment variable a bot chat's omp starts with its owner's host MCP scope in (the bridge's
/// `extensions/mcp-bot-scope.ts` `BOT_HOST_MCP_ENV`).
pub const BOT_HOST_MCP_ENV: &str = "MOMO_BOT_HOST_MCP";
/// What the memory upkeep routine asks of the bot (Orca's bot tidy-up, `BotTidyUpSection.tsx`): its changes, which the
/// core checks and writes (`bot_memory.rs`: the topic files and the archive first, then MEMORY.md; the history row the
/// bot page reviews and undoes), never the files edited by the model. It asks for no copy of anything.
pub(crate) const TIDY_PROMPT: &str = "Tidy your memory: read MEMORY.md in your folder (and memory/archive.md or a topic file memory/<topic>.md when a line needs it). Then call momo_bot once with action memory_tidy and every change in changes: merge lines that say the same thing and keep one of them word for word ({\"op\":\"merge\",\"lines\":[...],\"keep\":\"...\"}), file a detail into a topic ({\"op\":\"file\",\"line\":\"...\",\"topic\":\"...\"}) and move a line that no longer matters to the archive ({\"op\":\"archive\",\"line\":\"...\"}), naming each line as MEMORY.md writes it. Your owner's rules and undated lines stay as they are, and no change writes new words. Momo writes every file and lists the changes for your owner. Do not edit memory files yourself; no posts, no edits to projects, no sessions opened. Call it with no changes when nothing needs tidying. End with NO_REPLY.";
/// How `bots_from` ends its refusal of an action it does not know or allow. Released hosts say it: never change it.
const REFUSED_HERE: &str = " the bots of this computer.";
/// What a paired device may ask of this computer's bots (`bots_from`).
const FROM_DEVICE: [&str; 19] = [
    "get",
    "create",
    "createFolder",
    "homeChat",
    "update",
    "deletePreview",
    "delete",
    "item",
    "itemBatch",
    "itemsOpened",
    "file",
    "memoryHistory",
    "learning",
    "stopWorker",
    "handTo",
    "connect",
    "disconnect",
    "importSources",
    "access",
];

/// A paired bot command that returns its own payload instead of a new roster.
fn direct_bot_answer(action: &str) -> bool {
    matches!(
        action,
        "file"
            | "memoryHistory"
            | "learning"
            | "deletePreview"
            | "createFolder"
            | "homeChat"
            | "importSources"
            | "packageExport"
            | "access"
    )
}

/// The longest first message a create may carry (a template's or an import's kickoff).
const KICKOFF_MAX: usize = 8_000;

fn allowed_create_fields(request: &Value, action: &str) -> bool {
    request.as_object().is_some_and(|fields| {
        fields.iter().all(|(key, value)| match key.as_str() {
            "action" | "name" => value.is_string(),
            "purpose" | "soul" | "kickoff" | "avatarColor" | "avatarShape"
                if action == "create" =>
            {
                value.is_string()
            }
            "avatarAuto" if action == "create" => value == true,
            "model" if action == "create" => true,
            "routines" if action == "create" => value.is_array(),
            "skills" if action == "create" => value.as_array().is_some_and(|skills| {
                skills
                    .iter()
                    .all(|skill| bot_files::seed_skill(skill).is_ok())
            }),
            _ => false,
        })
    })
}

/// A changed bot context reached the chat's next turn (`agent_control_bot`'s `instructions`).
pub const APPLIED_LIVE: &str = "applied_live";
/// The chat's conversation keeps the rules it started with until the chat's next conversation (a lane that cannot hand
/// it changed ones, `sidecar/bot_rules.rs` `adoption`).
pub const PENDING_NEXT_SESSION: &str = "pending_next_session";

/// How the bot context just handed to `tab` takes effect: what its lane said (`sidecar/bot_rules.rs` `adoption`), else
/// what its backend does with a changed instruction (omp's bridge builds the section into every turn).
fn instruction_adoption(tab: &ControlTab, data: Option<&Value>) -> &'static str {
    match data
        .and_then(|data| data.get("instructions"))
        .and_then(Value::as_str)
    {
        Some(PENDING_NEXT_SESSION) => PENDING_NEXT_SESSION,
        Some(_) => APPLIED_LIVE,
        None if tab
            .backend
            .unwrap_or(crate::agent::BackendId::Omp)
            .supports(crate::agent::HarnessCapability::LiveInstructionUpdate) =>
        {
            APPLIED_LIVE
        }
        None => PENDING_NEXT_SESSION,
    }
}

/// A new id: `<prefix>-` and 12 hex digits from the system's random generator.
pub fn new_id(prefix: &str) -> String {
    let mut bytes = [0u8; 6];
    let _ = crate::sys::random(&mut bytes);
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{prefix}-{hex}")
}

/// The outbox pass over the receivers' live tabs on this computer and its paired devices; a paused bot's chat is held.
struct OutboxTabs<'a> {
    control: &'a AgentControl,
}

/// A mail that starts a turn whatever its kind: an idle chat starts its turn, a running one reads it at its next step.
pub(super) const WAKING: MailDelivery = MailDelivery {
    trigger_turn: true,
    aside: true,
};

/// The tab may switch sessions even after reach returns. The receiver checks
/// the path at delivery and echoes it when acknowledging the journal entry.
pub(super) fn session_mail_details(mail: &Mail, session: &str) -> Value {
    let mut details = mail_details(mail);
    details["itemSession"] = json!(session);
    details
}

// Outbox-only metadata. Never send this field to a chat or infer a destination from its path.
const HELD_GROUP: &str = "heldGroupOrigin";

impl RedeliverDeps for OutboxTabs<'_> {
    fn tab_of(&self, session_path: &str, device: Option<&str>) -> Option<String> {
        let state = self.control.host.state();
        state
            .tabs
            .iter()
            .find(|tab| {
                tab.session_path.as_deref() == Some(session_path) && tab.device.as_deref() == device
            })
            .map(|tab| tab.tab_id.clone())
    }

    fn held(&self, session_path: &str, device: Option<&str>) -> bool {
        self.control.host.holds(session_path, device)
    }

    async fn reroute(&self, mail: &OutboxMail) -> bool {
        let Some(value) = mail.details.get(HELD_GROUP) else {
            return false;
        };
        if let Ok(origin) = serde_json::from_value::<GroupOrigin>(value.clone())
            && let Err(error) = self.control.resume_group_report(&origin, mail).await
        {
            eprintln!(
                "[bots] group report {} still pending: {}",
                mail.id,
                error.message()
            );
        }
        true
    }

    async fn send(&self, tab_id: &str, mail: &OutboxMail) -> Option<MailAnswer> {
        let host = &self.control.host;
        // Withdrawn since this pass listed it (a stop, a deleted bot).
        if !host.outbox()?.holds(&mail.id) {
            return None;
        }
        // A group's question goes in under its room's gate, and only while the room still waits for it.
        if let Some(ask) = RoomAsk::of(mail) {
            return self.control.room_redeliver(ask, tab_id, mail).await;
        }
        if let Some(asked) = AwayAsk::of(mail) {
            return self.control.away_redeliver(&asked, tab_id, mail).await;
        }
        let pin = host.pin_at(tab_id, &mail.session_path, mail.device.as_deref());
        for_session(pin, self.hand(tab_id, mail)).await
    }
}

impl OutboxTabs<'_> {
    async fn hand(&self, tab_id: &str, mail: &OutboxMail) -> Option<MailAnswer> {
        if self.control.host.start_for_mail(tab_id, mail.delivery) {
            return None;
        }
        let host = &self.control.host;
        let mut mail = mail.clone();
        let images = host.prepare_redelivery(tab_id, &mut mail).await?;
        // The report body escapes mail tags. Refresh Momo's instructions
        // separately from the author's text, including on older outbox entries.
        if mail.details["kind"] == "done"
            && let Some(from) = mail.details["from"].as_str()
            && let Some((_, previous)) = mail.content.split_once("\n</momo-mail>")
        {
            let state = self.control.host.state();
            let worker = state.tabs.iter().find(|tab| {
                (tab.tab_id == from || tab.former_ids.iter().any(|id| id == from))
                    && tab.device == mail.from_device
                    && tab.session_path.as_deref().unwrap_or(&tab.tab_id)
                        == mail.from.as_deref().unwrap_or(from)
            });
            let guidance = if let Some(worker) = worker {
                let opener = state.tabs.iter().find(|tab| tab.tab_id == tab_id);
                self.control.refreshed_done_guidance(
                    worker,
                    opener,
                    mail.details["dispatch"].as_str(),
                    previous,
                )
            } else if self
                .control
                .fate_of(&state, from)
                .is_some_and(|fate| fate.state == FateState::Deleted)
            {
                "The worker session was deleted. Use this report and skip session lookup."
                    .to_owned()
            } else {
                DELAYED_REPORT.to_owned()
            };
            let (source, report) = host.outbox()?.done_source(&mail)?;
            let answer = host
                .send_done_versions(tab_id, &mail, &images, Some(guidance))
                .await
                .ok()??;
            // The sweep may even settle the outbox before auto_done runs.
            if self.control.mailbox.received_done(
                tab_id,
                worker.map_or(from, |tab| tab.tab_id.as_str()),
                &mail,
                source.as_deref(),
                report.as_deref(),
            ) {
                self.control.arrive(tab_id);
            }
            return Some(answer);
        }
        host.send_mail_with(tab_id, &mail.content, &mail.details, mail.delivery, &images)
            .await
            .ok()
            .flatten()
    }
}

const DELAYED_REPORT: &str = "This is a delayed report. Use this result and confirm current status before taking further action.";

impl Host {
    /// A repeated post and the periodic sweep must retry the same delivery.
    pub(in crate::agentctl::service) async fn send_done_versions(
        &self,
        tab_id: &str,
        mail: &OutboxMail,
        images: &[Value],
        guidance: Option<String>,
    ) -> R<Option<MailAnswer>> {
        let mut current = mail;
        let mut prior;
        loop {
            match self
                .send_done_upload(tab_id, current, images, guidance.clone())
                .await
            {
                Err(error) if self.retry_conflict(tab_id, current, &error) => {
                    let Some(previous) = self
                        .outbox()
                        .and_then(|outbox| outbox.previous_upload(current))
                    else {
                        return Err(error);
                    };
                    prior = previous;
                    current = &prior;
                }
                result => return result,
            }
        }
    }

    fn retry_conflict(&self, tab_id: &str, mail: &OutboxMail, error: &Fail) -> bool {
        error.message().ends_with(REPORT_CONFLICT)
            && self.state().tabs.iter().any(|tab| {
                tab.tab_id == tab_id
                    && tab.session_path.as_ref() == Some(&mail.session_path)
                    && tab.device == mail.device
            })
            && !self.holds(&mail.session_path, mail.device.as_deref())
    }

    async fn send_done_upload(
        &self,
        tab_id: &str,
        mail: &OutboxMail,
        images: &[Value],
        guidance: Option<String>,
    ) -> R<Option<MailAnswer>> {
        let outbox = self
            .outbox()
            .ok_or_else(|| Fail::other("Missing report outbox"))?;
        let original = (mail.content.as_str(), &mail.details);
        if let Some((body, previous)) = mail.content.split_once("\n</momo-mail>") {
            let instructions = outbox
                .done_instructions(mail, guidance.unwrap_or_else(|| DELAYED_REPORT.to_owned()))
                .ok_or_else(|| Fail::other("Could not keep the report for delivery"))?;
            let mut details = mail.details.clone();
            let dated = super::auto::delayed_settlement(previous, body);
            let body = dated.as_deref().unwrap_or(body);
            if let Some(text) = mail.details["text"]
                .as_str()
                .and_then(|text| super::auto::delayed_settlement(previous, text))
            {
                details["text"] = json!(text);
            }
            // Only a payload conflict proves the receiver already has this id.
            // Try earlier handoffs verbatim, including the original from legacy
            // outboxes. A timeout or other refusal leaves the report queued.
            for instruction in instructions {
                let content = format!("{body}\n</momo-mail>\n{instruction}");
                match self
                    .send_mail_with(tab_id, &content, &details, mail.delivery, images)
                    .await
                {
                    Err(error) if self.retry_conflict(tab_id, mail, &error) => {}
                    Ok(Some(answer)) => {
                        outbox.confirm_done(&mail.id, original, (&content, &details));
                        return Ok(Some(answer));
                    }
                    other => return other,
                }
            }
        }
        let answer = self
            .send_mail_with(tab_id, &mail.content, &mail.details, mail.delivery, images)
            .await?;
        if answer.is_some() {
            outbox.confirm_done(&mail.id, original, original);
        }
        Ok(answer)
    }
}

fn with_command_outcome(mut state: Value, mut answer: Value) -> Value {
    for field in ["refused", "deleteChanged", "deleted", "itemBatchResult"] {
        if let Some(value) = answer.get_mut(field) {
            state[field] = value.take();
        }
    }
    state
}

// Paired hosts meter waking answers under `item`; a retryable bulk move or snooze can never carry one.
pub(super) fn validate_item_batch(request: &Value) -> R<()> {
    let Some(fields) = request.as_object() else {
        return fail("An item batch must be an object.");
    };
    if !request["requestId"].as_str().is_some_and(|id| {
        !id.is_empty()
            && id.trim() == id
            && !id.contains(char::is_control)
            && id.chars().count() <= 200
    }) {
        return fail("An item batch needs a requestId of 1 to 200 characters.");
    }
    if !request["ids"].as_array().is_some_and(|ids| {
        !ids.is_empty()
            && ids
                .iter()
                .all(|id| id.as_str().is_some_and(|id| !id.is_empty()))
    }) {
        return fail("An item batch needs item ids.");
    }
    let snooze = fields.contains_key("snoozeUntil");
    let allowed = fields.keys().all(|key| match key.as_str() {
        "action" | "ids" | "requestId" => true,
        "snoozeUntil" => snooze,
        "status" | "wait" | "note" => !snooze,
        _ => false,
    });
    let valid = if snooze {
        request["snoozeUntil"].is_null()
            || request["snoozeUntil"]
                .as_str()
                .and_then(parse_iso)
                .is_some()
    } else {
        request["status"]
            .as_str()
            .is_some_and(|s| STATUSES.contains(&s))
            && ["wait", "note"]
                .iter()
                .all(|key| fields.get(*key).is_none_or(Value::is_string))
    };
    if !allowed || !valid {
        return fail(
            "An item batch takes only a status and optional wait or note, or snoozeUntil.",
        );
    }
    Ok(())
}

#[cfg(test)]
thread_local! {
    /// How many bot passes handed out contexts (`feed_bots`) on this test's thread.
    pub(crate) static FEEDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl AgentControl {
    // ---- the registry ------------------------------------------------------------------------------------------------

    /// Keeps `Host::held` in step with the paused bots.
    pub fn hold_paused(&self) {
        let paused: HashSet<String> = self.bots().paused_sessions().into_iter().collect();
        *self.host.held.rewrite() = paused;
    }

    /// Something of the bots or their items changed: held mail follows the pauses, paired devices hear what changed of
    /// this computer's bots (`botsShared`, nothing when nothing they get changed), and main hears the new state.
    pub fn bots_changed(&self) {
        self.release_home_threads();
        self.hold_paused();
        self.items_v2_changed(true, true);
        self.legacy_bots_changed();
    }

    pub fn items_legacy_audience(&self, local: bool, peer: bool) {
        self.mem().legacy_bot_audience = (local, peer);
    }

    pub(super) fn legacy_bots_changed(&self) {
        let (local, peer) = self.mem().legacy_bot_audience;
        if !local && !peer {
            return;
        }
        let own = self.own_bots_state();
        if peer && let Some(change) = self.across().share.take(&own) {
            self.host
                .port()
                .tell("botsShared", &json!({ "change": change }));
        }
        if local {
            let state = self.with_copies(own);
            self.host
                .port()
                .tell("botsChanged", &json!({ "state": state }));
        }
    }

    /// `BotsState`: this computer's bots and items, and (`remote`) the paired hosts' as last heard.
    pub fn bots_state(&self) -> Value {
        self.with_copies(self.own_bots_state())
    }

    fn with_copies(&self, mut state: Value) -> Value {
        let remote = self.across().copies.json();
        if !remote.is_empty() {
            state["remote"] = json!(remote);
        }
        state
    }

    /// This computer's bots with their specialty, and the items with what is read at this moment.
    fn own_bots_state(&self) -> Value {
        let now = self.now();
        let bots: Vec<BotRecord> = self.bots().all().to_vec();
        let state = self.host.state();
        let landings = self.items_feed.relock().landings.clone();
        let (items, worker_items) = {
            let items = self.items();
            let worker_items = collect_worker_items(&items, &bots, &state.tabs);
            let rows = items
                .visible(now)
                .map(|item| {
                    let item = super::items::board_item(&items, item);
                    let bot = bots.iter().find(|bot| bot.id == item.bot);
                    let mut row = json!(item.v1());
                    super::items_feed::decorate_board_row(
                        &mut row, &item, bot, &state, &items, now, None,
                    );
                    landings.decorate(&mut row);
                    row
                })
                .collect();
            (rows, worker_items)
        };
        let rows = Value::Array(items);
        let mut snapshot = self.bot_metadata(bots, &state, BotView::Legacy, &worker_items);
        snapshot["items"] = rows;
        snapshot
    }

    /// The lookup flag belongs to the live tab, not to the saved session.
    pub(super) fn bot_worker_rows(
        &self,
        workers: &[BotWorker],
        tabs: &[ControlTab],
        item_links: Option<&WorkerItems>,
    ) -> Vec<Value> {
        let mut rows: Vec<_> = workers
            .iter()
            .map(|worker| worker_json(worker, tabs, item_links))
            .collect();
        let mem = self.mem();
        for row in &mut rows {
            if row["tabId"]
                .as_str()
                .is_some_and(|id| mem.throwaway.contains(id))
            {
                row["throwaway"] = json!(true);
            }
        }
        rows
    }

    pub(super) fn bot_metadata(
        &self,
        bots: Vec<BotRecord>,
        state: &super::super::host::HostState,
        view: BotView,
        worker_items: &HashMap<String, WorkerItems>,
    ) -> Value {
        let profile = self.bots().profile().map(Path::to_owned);
        let coordinator = profile.as_deref().and_then(own_coordinator);
        // No old id may shadow a current chat. Never share a title across conflicting owners.
        let mut registered = HashMap::new();
        for (owner, bot) in bots.iter().enumerate() {
            for id in bot.home.iter().chain(&bot.sessions) {
                let entry = registered.entry(id.clone()).or_insert(Some(owner));
                if *entry != Some(owner) {
                    *entry = None;
                }
            }
        }
        let bots_json: Vec<Value> = bots
            .into_iter()
            .map(|mut bot| {
                // Consume the read snapshot. Never encode the entire worker history only
                // to replace it with the visible tail, or encode private receipts and pins.
                let workers = std::mem::take(&mut bot.workers);
                let mut pins = std::mem::take(&mut bot.chat_pins);
                let mut aliases = std::mem::take(&mut bot.superseded_sessions);
                let room_chats = std::mem::take(&mut bot.room_chats);
                bot.model_due.clear();
                let runs = runs_on(&bot, coordinator.as_ref());
                let native_home = bot.home_handle.take().is_some();
                let peer_create = bot.peer_create.take();
                bot.creation_receipt = None;
                bot.ownership_receipt = None;
                bot.folder_identity = None;
                bot.managed_folder = None;
                if let Some(intent) = &mut bot.moving {
                    intent.bindings = None;
                }
                let mut value = serde_json::to_value(&bot).unwrap_or(Value::Null);
                if let Some(fields) = value.as_object_mut() {
                    fields.insert("itemReceipts".into(), Value::Bool(true));
                    fields.remove("groupModel");
                    if let Some(runs) = runs {
                        fields.insert("runs".into(), runs);
                    }
                    if !room_chats.is_empty() {
                        // A device that holds one of them tells it from the bot's own chats (`said_by_remote`).
                        fields.insert("roomChats".into(), json!(room_chats));
                    }
                    // Path tombstones already compare canonical keys. Only a pin deleted
                    // by saved id needs its aliases added to that set.
                    let pruned_keys: HashSet<String> = pins
                        .iter()
                        .filter(|pin| state.deleted_local_id(&pin.id).is_some())
                        .map(|pin| super::super::host::canonical_local_path_key(&pin.path))
                        .collect();
                    // Even a replaced pin can identify a deletion by saved id.
                    let deleted = |path: &str| {
                        state.deleted_at_path(path, None).is_some()
                            || (!pruned_keys.is_empty()
                                && pruned_keys
                                    .contains(&super::super::host::canonical_local_path_key(path)))
                    };
                    if !aliases.is_empty() {
                        // Only publish links to listed sessions. Check each distinct target once.
                        let mut targets: HashMap<_, Option<bool>> =
                            bot.sessions.iter().map(|id| (id.as_str(), None)).collect();
                        aliases.retain(|old, current| {
                            let Some(ready) = targets.get_mut(current.as_str()) else {
                                return false;
                            };
                            !old.is_empty()
                                && !current.is_empty()
                                && !registered.contains_key(old)
                                && !deleted(old)
                                && *ready.get_or_insert_with(|| {
                                    !deleted(current)
                                        && bot.live_alias_target(
                                            profile.as_deref(),
                                            Some(state),
                                            current,
                                        )
                                })
                        });
                        if !aliases.is_empty() {
                            pins.retain(|pin| !aliases.contains_key(&pin.path));
                            fields.insert("sessionAliases".into(), json!(aliases));
                        }
                    }
                    let live_pin = pins
                        .iter()
                        .filter(|pin| bot.home.as_ref() == Some(&pin.path))
                        .chain(&pins)
                        .find(|pin| !room_chats.contains(&pin.path) && !deleted(&pin.path));
                    if native_home {
                        fields.insert("chatHome".into(), json!(bot.home));
                    } else if let Some(home) = live_pin {
                        fields.insert("chatHome".into(), json!(home.path));
                    }
                    let live_sessions: Vec<&String> =
                        bot.sessions.iter().filter(|path| !deleted(path)).collect();
                    if live_sessions.len() != bot.sessions.len() {
                        fields.insert("sessions".into(), json!(live_sessions));
                    }
                    if bot.home.as_deref().is_some_and(deleted) {
                        let replacement = live_pin.map(|pin| pin.path.as_str()).or_else(|| {
                            let mut chats = live_sessions.iter();
                            let own = chats.find(|path| !room_chats.contains(path));
                            own.map(|path| path.as_str())
                        });
                        fields.insert("home".into(), json!(replacement));
                    }
                    // The ordinary catalog omits native bot chats. Resolve only registered
                    // ids from this profile's journal headers, never scan transcripts.
                    if let Some(profile) = profile.as_deref() {
                        let home = fields.get("home").and_then(Value::as_str);
                        let mut titles = serde_json::Map::new();
                        for id in live_sessions {
                            if home == Some(id.as_str())
                                || registered[id].is_none()
                                || !crate::schedules::rules::native_session_id(id)
                                || id.starts_with("momo-journal:")
                            {
                                continue;
                            }
                            if let Some(title) =
                                crate::sessions::bot_chat_journals(profile, &bot.folder, id).title
                            {
                                titles.insert(id.clone(), Value::String(title));
                            }
                        }
                        if !titles.is_empty() {
                            fields.insert("sessionTitles".into(), Value::Object(titles));
                        }
                    }
                    if let Some(peer) = &peer_create {
                        let pending = if bot.home.is_none() {
                            Some("home")
                        } else if let Some(mail) = peer.mail.as_ref().filter(|mail| !mail.journaled)
                        {
                            Some(if mail.limited { "limit" } else { "kickoff" })
                        } else if !peer.routines.is_empty() {
                            Some("home")
                        } else {
                            None
                        };
                        if let Some(reason) = pending {
                            fields.insert("peerPending".into(), json!(reason));
                        }
                    }
                }
                if let Some(said) = specialty(Path::new(&bot.folder)) {
                    value["specialty"] = json!(said);
                }
                let item_links = worker_items.get(&bot.id);
                value["workers"] = Value::Array(self.bot_worker_rows(
                    &workers[workers.len().saturating_sub(WORKERS_KEPT)..],
                    &state.tabs,
                    item_links,
                ));
                if view == BotView::Peer {
                    super::bots_share::peer_bot(value)
                } else {
                    // The legacy snapshot may predate a completed rename or deletion.
                    // Serialize overlay writes with unregister and use the current record.
                    let live = (view == BotView::Legacy).then(|| self.bots());
                    let current = live.as_ref().and_then(|bots| {
                        bots.all()
                            .iter()
                            .find(|b| b.id == bot.id && b.moving.is_none())
                    });
                    value["launch"] =
                        json!(self.bot_launch(current.unwrap_or(&bot), current.is_some()));
                    value
                }
            })
            .collect();
        let mut metadata = json!({});
        metadata["bots"] = Value::Array(bots_json);
        metadata["rooms"] = self.rooms_view_for(view == BotView::Peer);
        metadata
    }

    /// The flags each chat of `bot` starts with (main adds them to every spawn in its folder): the approval mode its
    /// owner picked (`--approval-mode`, stock's runtime override), and a settings overlay naming its own `skills/` and
    /// its skill projects' skill folders (`--config`, `skills.customDirectories`). Shortcut: the overlay stands in for a
    /// global `skills.customDirectories` in the bot's chats; merge the two when someone needs both.
    fn bot_launch(&self, bot: &BotRecord, prepare: bool) -> Vec<String> {
        let mut flags: Vec<String> = Vec::new();
        if let Err(error) = self.launch_flags(bot, prepare, &mut flags) {
            eprintln!(
                "[bots] {}: skill projects not saved: {}",
                bot.name,
                error.message()
            );
        }
        flags
    }

    pub(super) fn refresh_bot_launch(&self, bot: &BotRecord) -> R<()> {
        self.launch_flags(bot, true, &mut Vec::new())
    }

    /// The registry is persisted input. Neither a corrupted id nor a linked overlay
    /// directory may redirect a bot rename or deletion into somebody else's project.
    fn bot_config_file(&self, id: &str) -> R<Option<PathBuf>> {
        let Some(dir) = &self.bot_config_dir else {
            return Ok(None);
        };
        if id.is_empty() || id.contains(['/', '\\', ':', '\0']) {
            return fail("Invalid bot configuration name.");
        }
        let file = dir.join(format!("{id}.yml"));
        for (path, directory) in [(dir, true), (&file, false)] {
            match path.symlink_metadata() {
                Ok(meta)
                    if !crate::fs::disk::linked(&meta)
                        && (if directory {
                            meta.is_dir()
                        } else {
                            meta.is_file()
                        }) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                _ => {
                    return fail(format!(
                        "Cannot verify the bot configuration at {}.",
                        path.display()
                    ));
                }
            }
        }
        Ok(Some(file))
    }

    /// Called under the registry lock also used for launch preparation.
    pub(super) fn remove_bot_config(&self, id: &str) -> R<()> {
        match self.bot_config_file(id) {
            Ok(Some(file)) => crate::disk::saves::remove_kept(&file)
                .map_err(|error| Fail::Tool(error.to_string()))?,
            Ok(None) => {}
            Err(error) => eprintln!("[bots] kept unverified configuration: {}", error.message()),
        }
        Ok(())
    }

    fn launch_flags(&self, bot: &BotRecord, prepare: bool, flags: &mut Vec<String>) -> R<()> {
        if let Some(mode) = &bot.chat_approval {
            flags.extend(["--approval-mode".to_owned(), mode.clone()]);
        }
        // Project folders use the same Momo root as the Skills Hub and native routing.
        let own_skills = crate::paths::bot_skills_dir(Path::new(&bot.folder));
        let own_skills = own_skills.is_dir().then_some(own_skills);
        if (own_skills.is_some() || !bot.skill_projects.is_empty())
            && let Some(file) = self.bot_config_file(&bot.id)?
        {
            if !prepare {
                flags.extend(["--config".to_owned(), file.to_string_lossy().into_owned()]);
                return Ok(());
            }
            let folders: Vec<String> = own_skills
                .iter()
                .map(|own| own.to_string_lossy().into_owned())
                .chain(bot.skill_projects.iter().map(|project| {
                    Path::new(project)
                        .join(super::skills::MOMO_SKILLS)
                        .to_string_lossy()
                        .into_owned()
                }))
                .collect();
            let text = json!({ "skills": { "customDirectories": folders } }).to_string();
            if std::fs::read_to_string(&file).ok().as_deref() != Some(text.as_str()) {
                std::fs::create_dir_all(file.parent().expect("inside bot-config"))
                    .map_err(|error| Fail::Tool(error.to_string()))?;
                // A rejected overlay must never overwrite a rollback in a later disk-full retry.
                crate::disk::saves::SAVES
                    .commit(&file, text.as_bytes(), 0o600)
                    .map_err(|error| Fail::Tool(error.message))?;
            }
            flags.extend(["--config".to_owned(), file.to_string_lossy().into_owned()]);
        }
        Ok(())
    }

    /// What a spawn in `cwd` adds when it is a bot's folder (main's `botLaunchFor`): the flags (`bot_launch`) and the
    /// environment, which carries the host MCP servers the owner allows (`BOT_HOST_MCP_ENV`: JSON null = every one, a
    /// list = only those), so the chat is held to them from its omp's start, before its first bot pass.
    pub fn bot_launch_for(&self, cwd: &str) -> Value {
        let bots = self.bots();
        let Some(bot) = bots.of_folder(cwd) else {
            return json!({ "args": [], "env": {} });
        };
        let scope = serde_json::to_string(&bot.host_mcp).unwrap_or_else(|_| "[]".to_owned());
        let mut env = json!({ BOT_HOST_MCP_ENV: scope });
        if let Some(home) = &bot.home {
            env["MOMO_BOT_TITLE_HOME"] = json!(home);
        }
        json!({ "args": self.bot_launch(bot, bot.moving.is_none()), "env": env, "approvalMode": bot.chat_approval })
    }

    /// A stale owner request must never pick a different bot whose display name equals the old id.
    pub(super) fn bot_by_id(&self, id: &str) -> R<BotRecord> {
        self.bots()
            .all()
            .iter()
            .find(|bot| bot.id == id)
            .cloned()
            .ok_or_else(|| Fail::Tool("That bot is gone.".into()))
    }

    /// The bot `key` names (its name or id).
    pub fn bot_named(&self, key: &str) -> R<BotRecord> {
        match self.bots().find(key) {
            Some(bot) => Ok(bot.clone()),
            None => fail(format!(
                "No bot \"{key}\". momo_bot {{\"action\":\"list\"}} lists them."
            )),
        }
    }

    /// The bot whose chat runs in `cwd`.
    pub fn bot_of_folder(&self, cwd: &str) -> Option<BotRecord> {
        self.bots().of_folder(cwd).cloned()
    }

    /// The paused bot `tab` is a chat of, refused by name: a send, a wake or a hand-over to it starts nothing.
    pub fn refuse_paused(&self, tab: &ControlTab) -> R<()> {
        Self::refuse_paused_in(&self.bots(), tab)
    }

    pub(in crate::agentctl::service) fn refuse_paused_in(bots: &Bots, tab: &ControlTab) -> R<()> {
        if tab.device.is_some() {
            return Ok(());
        }
        let Some(path) = tab.session_path.as_deref() else {
            return Ok(());
        };
        match Self::paused_name(bots, path) {
            Some(name) => fail(format!("The bot {name} is paused")),
            None => Ok(()),
        }
    }

    /// The name of the paused bot `session_path` is a chat of.
    pub fn paused_bot_of(&self, session_path: &str) -> Option<String> {
        Self::paused_name(&self.bots(), session_path)
    }

    fn paused_name(bots: &Bots, session_path: &str) -> Option<String> {
        bots.of_session(session_path)
            .filter(|bot| bot.paused)
            .map(|bot| bot.name.clone())
    }

    fn default_bot_folder(&self, bots: &Bots, name: &str) -> R<PathBuf> {
        let Some(root) = &self.bots_root else {
            return fail("Name the bot's folder: this app has no bots folder.");
        };
        if name.is_empty() {
            return Ok(root.clone());
        }
        super::bot_folders::available(root, bots, name, None)
    }

    /// Makes a bot: its folder (`~/.momo/bots/<slug>`, made unique, unless one is named) exists afterwards. Its first run
    /// starts: once its home chat exists, Momo speaks first there (`bot_first_run.rs`).
    pub fn create_bot(
        &self,
        name: &str,
        folder: Option<&str>,
        model: Option<&str>,
    ) -> R<BotRecord> {
        self.create_seeded_bot(name, folder, model, None)
    }

    /// An import can fail after writing some files. Hold the same registry lock as
    /// creation and publish only after the package has been completely written.
    pub(super) fn create_seeded_bot(
        &self,
        name: &str,
        folder: Option<&str>,
        model: Option<&str>,
        package: Option<&bot_package::Package>,
    ) -> R<BotRecord> {
        let mut bots = self.bots();
        let mut unique = name.trim().to_owned();
        if package.is_some() {
            let mut n = 2;
            while bots.find(&unique).is_some() {
                unique = format!("{} {n}", name.trim());
                n += 1;
            }
        }
        let mut bot = self.prepare_bot(&bots, &unique, folder)?;
        Avatar::default()
            .for_create(bots.all(), true)
            .apply(&mut bot);
        bot.model = model
            .and_then(crate::agent::concrete_model)
            .map(str::to_owned);
        if let Some(package) = package {
            if let Err(error) = bot_package::seed(Path::new(&bot.folder), &bot.name, package) {
                self.discard_unpublished(&bots, &bot);
                return Err(error);
            }
            bot.stale_days = package.stale_days.filter(|days| *days > 0.0);
        }
        self.publish_bot(&mut bots, &bot)?;
        drop(bots);
        self.items().new_board(&bot.id);
        self.bots_changed();
        Ok(bot)
    }

    fn publish_bot(&self, bots: &mut Bots, bot: &BotRecord) -> R<()> {
        bots.add_checked(bot.clone()).map_err(|error| {
            self.discard_unpublished(bots, bot);
            Fail::Tool(error)
        })
    }

    fn prepare_bot(&self, bots: &Bots, name: &str, folder: Option<&str>) -> R<BotRecord> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > NAME_MAX {
            return fail(format!("A bot's name is 1 to {NAME_MAX} characters."));
        }
        if bots.find(name).is_some() {
            return fail(format!("There is already a bot named \"{name}\"."));
        }
        let custom = folder.map(str::trim).filter(|folder| !folder.is_empty());
        let folder: PathBuf = match custom {
            Some(folder) => {
                if !Path::new(folder).is_absolute() {
                    return fail("folder must be an absolute path.");
                }
                // `link/` names the link's own folder to `lstat`, never where it leads.
                crate::paths::without_trailing_separators(Path::new(folder))
            }
            None => self.default_bot_folder(bots, name)?,
        };
        let folder_text = folder.to_string_lossy().into_owned();
        if let Some(other) = bots.of_folder(&folder_text) {
            return fail(format!(
                "{folder_text} is already the folder of the bot {}.",
                other.name
            ));
        }
        let made = if custom.is_some() {
            std::fs::create_dir_all(&folder)
        } else {
            // Never through a link from the home folder down to the bots folder.
            crate::paths::make_real_bots_root(folder.parent().expect("bot folder beneath root"))
                .map_err(std::io::Error::other)
                .and_then(|()| std::fs::create_dir(&folder))
        };
        if let Err(error) = made {
            return fail(format!("Could not make the folder {folder_text}: {error}"));
        }
        Ok(BotRecord {
            id: new_id("bot"),
            name: name.to_owned(),
            folder: folder_text,
            managed_folder: Some(custom.is_none()),
            folder_identity: if custom.is_none() {
                Some(
                    crate::fs::disk::directory_identity(&folder)
                        .map_err(|e| Fail::Tool(e.to_string()))?,
                )
            } else {
                None
            },
            all_paired: Some(true),
            stale_days: Some(STALE_DAYS),
            created_at: crate::aimemory::value::iso(self.now().max(0.0) as u64),
            first_run: true,
            ..BotRecord::default()
        })
    }

    /// Pauses or resumes a bot (durable). A resume hands its held mail over at once, each report once.
    pub async fn set_paused(&self, id: &str, paused: bool) -> R<BotRecord> {
        if !paused && self.bot_by_id(id)?.needs_project == Some(true) {
            return fail(
                "Connect a registered project in the bot’s project skills before resuming.",
            );
        }
        let Some(bot) = self.bots().change(id, |bot| bot.paused = paused) else {
            return fail("That bot is gone.");
        };
        self.bots_changed();
        if paused {
            self.return_bot_asks(id).await?;
        } else {
            self.redeliver_mail_now().await;
            for session in bot
                .home
                .iter()
                .filter(|home| !bot.sessions.contains(home))
                .chain(&bot.sessions)
            {
                self.deliver_item_mail(session).await;
            }
            // Recovery can be queued before the bot has a Home.
            self.deliver_item_mail(&format!("group:{id}")).await;
        }
        Ok(bot)
    }

    /// One pass over the mail outbox (the timer's and a resumed bot's): passes never overlap; one asked while another
    /// runs makes that one run once more, so a report kept meanwhile is not missed. Each report has its id, and the
    /// receiver's bridge drops an id it already holds, so a report handed again is never delivered twice.
    pub async fn redeliver_mail_now(&self) {
        let Some(outbox) = self.host.outbox().cloned() else {
            return;
        };
        {
            let mut mem = self.mem();
            if mem.redelivering {
                mem.redeliver_again = true;
                return;
            }
            mem.redelivering = true;
        }
        loop {
            redeliver_mail(&outbox, &OutboxTabs { control: self }).await;
            let mut mem = self.mem();
            if !mem.redeliver_again {
                mem.redelivering = false;
                break;
            }
            mem.redeliver_again = false;
        }
    }

    /// `{deleteChanged}`: the plan changed since `expected` and nothing more was deleted; `{deleted}`: done, naming every
    /// chat session (or tab-only chat's tab id) the delete removed (`DeletePlan::deleted`).
    pub async fn delete_bot(&self, id: &str, expected: &Value) -> R<Value> {
        let _guard = self.bot_moves.write().await;
        let bot = self.bot_by_id(id)?;
        let plan = self.bot_delete_plan(&bot).await?;
        if !expected["digest"].is_string() {
            return fail("Open the bot's delete confirmation again.");
        }
        let actual = plan.preview(id);
        if &actual != expected {
            return Ok(json!({ "deleteChanged": actual }));
        }
        let _removing = plan
            .folder
            .as_ref()
            .map(|folder| {
                crate::disk::Removing::begin(Path::new(&folder.path)).ok_or_else(|| {
                    Fail::Tool("The bot folder is being restored. Try again.".into())
                })
            })
            .transpose()?;
        let routines = if plan.folder.is_some() {
            self.pause_bot_routines(&bot, &bot.folder, None).await?
        } else {
            None
        };
        self.return_bot_asks(id).await?;
        // Stop deliveries while the bot and its room chats still exist. Older
        // journals can have several groups with the same member.
        let active: Vec<_> = self
            .rooms()
            .all()
            .iter()
            .filter(|room| {
                room.members.iter().any(|member| member == id)
                    && room.open_turns(Some(id)).next().is_some()
            })
            .cloned()
            .collect();
        for room in active {
            self.stop_turns(&room, Some(id)).await;
        }
        // A stored chat first discovered here must still identify its wakes and held mail after a partial delete.
        for path in plan
            .chats()
            .filter(|path| is_absolute(path) && !bot.has_session(path))
        {
            self.bots().observe(&bot.folder, path);
        }
        // Finish any handoff before closing the chats; no pending answer may reopen one during deletion.
        let _delivery = self.item_delivery.lock().await;
        let deleted = plan.apply(self, id).await?;
        let chats: HashSet<&String> = bot
            .home
            .iter()
            .chain(&bot.sessions)
            .chain(&bot.room_chats)
            .chain(plan.chats())
            .collect();
        if let Some(source) = self.schedule_source(None) {
            for mut schedule in source.schedules().await? {
                let wakes_it = schedule
                    .draft
                    .wake_session
                    .as_ref()
                    .is_some_and(|session| chats.contains(session));
                if wakes_it
                    || plan.folder.as_ref().is_some_and(|folder| {
                        super::bot_move::within(&schedule.draft.cwd, &folder.path)
                    })
                {
                    source.remove(&schedule.id).await?;
                } else if let Some(folder) = plan.folder.as_ref()
                    && schedule.draft.enabled
                    && (super::bot_move::watch_path(&mut schedule.draft)
                        .is_some_and(|path| super::bot_move::within(path, &folder.path))
                        || matches!(&schedule.draft.results_to, Some(super::super::types::ScheduleResultsTo::Session { session }) if chats.contains(session)))
                {
                    // A different project's routine only watched this folder or reported
                    // to this chat. Keep the owner's draft without running a stale target.
                    source.set_enabled(&schedule.id, false).await?;
                }
            }
        }
        if let Some(routines) = &routines {
            routines.checkpoint().map_err(Fail::Tool)?;
        }
        if let Some(outbox) = self.host.outbox().cloned() {
            let mut senders: Vec<String> = Vec::new();
            for &chat in &chats {
                for mail in outbox.kept_for(chat) {
                    outbox.discard(&mail.id);
                    // A sender is a session file on this computer (a paired device's or a tab-only one is not told).
                    if let Some(from) = mail
                        .from
                        .filter(|from| mail.from_device.is_none() && is_absolute(from))
                        && !chats.contains(&from)
                        && !senders.contains(&from)
                    {
                        senders.push(from);
                    }
                }
            }
            for sender in senders {
                let text = format!(
                    "The bot {} was deleted; what you sent it was not delivered.",
                    bot.name
                );
                self.note_session(&sender, &text).await;
            }
        }
        // A chat may have appeared in another window while its siblings were closing.
        let remaining = self.bot_delete_plan(&self.bot_by_id(id)?).await?;
        if !plan.covers(&remaining) {
            return Ok(json!({ "deleteChanged": remaining.preview(id) }));
        }
        let tabs = if let Some(folder) = &plan.folder {
            let tabs = self.claim_idle(&folder.path).await?;
            self.host
                .ask::<()>("bots.forgetProject", json!({"folder":folder.path}))
                .await?;
            tabs
        } else {
            None
        };
        self.items().remove_bot(id).map_err(item_store_error)?;
        self.rooms().remove_bot(id);
        crate::routines::room_feeds::release(None, Some(id));
        self.unregister_bot(&bot, plan.folder.as_ref(), tabs)
            .await?;
        self.across().forget_asked(id);
        self.bots_changed();
        Ok(json!({ "deleted": deleted }))
    }

    pub(in crate::agentctl::service) fn queue_notice_id(prefix: &str) -> String {
        new_id(prefix)
    }

    /// One quiet note (no turn) into the session file `session_path` on this computer: handed to the tab that holds it
    /// now, else kept in the mail outbox until a tab opens it. Its id comes from the session and the text, so the same
    /// note asked twice is one note.
    pub async fn note_session(&self, session_path: &str, text: &str) {
        let id = format!(
            "note-{}",
            &sha256_hex(format!("{session_path}\n{text}").as_bytes())[..24]
        );
        let mail = Mail::new(&id, "momo", "Momo", "", MailKind::Note, text, self.now());
        self.mail_session(session_path, mail, false).await;
    }

    pub(super) fn group_paused(&self, origin: &GroupOrigin) -> bool {
        self.bots().find(&origin.bot).is_some_and(|bot| bot.paused)
    }

    /// Keep the original id and sender under the same TTL and conflict checks as
    /// Host::mail_held. A missing parent tab cannot identify a group destination.
    pub(in crate::agentctl::service) fn hold_group_report(
        &self,
        origin: &GroupOrigin,
        mail: &Mail,
    ) -> R<Option<bool>> {
        if !self.group_paused(origin) {
            return Ok(None);
        }
        let outbox = self
            .host
            .outbox()
            .ok_or_else(|| Fail::other("Cannot hold the paused bot's report."))?;
        let state = self.host.state();
        let sender = state.tabs.iter().find(|tab| tab.tab_id == mail.from);
        let mut details = mail_details(mail);
        details[HELD_GROUP] = json!(origin);
        let entry = OutboxMail {
            id: mail.id.clone(),
            session_path: self
                .group_chat(origin)
                .or_else(|| self.bot_by_id(&origin.bot).ok()?.home)
                .unwrap_or_else(|| origin.report_receiver()),
            device: None,
            from: Some(
                sender
                    .and_then(|tab| tab.session_path.clone())
                    .unwrap_or_else(|| mail.from.clone()),
            ),
            from_device: sender.and_then(|tab| tab.device.clone()),
            content: mail_text(mail),
            details,
            delivery: delivery_for(mail.kind),
            attachments: mail.attachments.clone(),
            attachments_corrupt: false,
            at: self.now(),
        };
        match outbox.register_report(
            entry,
            mail.report_key.as_deref(),
            sender.map_or(&[], |tab| tab.former_ids.as_slice()),
        ) {
            Registration::Conflict => fail(REPORT_CONFLICT),
            Registration::Settled => Ok(Some(true)),
            Registration::New | Registration::Retry(_) => Ok(Some(false)),
        }
    }

    async fn resume_group_report(&self, origin: &GroupOrigin, mail: &OutboxMail) -> R<()> {
        let Some(outbox) = self.host.outbox() else {
            return Ok(());
        };
        if self.group_paused(origin) || !outbox.holds(&mail.id) || mail.attachments_corrupt {
            return Ok(());
        }
        if self.group_followup(origin, &mail.id, &mail.content).await? {
            outbox.settle(&mail.id);
            return Ok(());
        }
        // The bot left while paused. Pin the fallback to its current Home, never
        // the former room thread or the tab that happened to replace it.
        let home = self.group_home(origin)?;
        let Some(tab) = self.host.reach(&home).await? else {
            return Ok(());
        };
        let pin = self.host.pin_at(&tab, &home, None);
        if self.host.holds(&home, None)
            || !outbox.holds(&mail.id)
            || self.group_home(origin)? != home
        {
            return Ok(());
        }
        let mut mail = mail.clone();
        let Some(images) =
            for_session(pin.clone(), self.host.prepare_redelivery(&tab, &mut mail)).await
        else {
            return Ok(());
        };
        if self.host.holds(&home, None)
            || self.group_home(origin)? != home
            || !outbox.holds(&mail.id)
        {
            return Ok(());
        }
        if let Some(fields) = mail.details.as_object_mut() {
            fields.remove(HELD_GROUP);
        }
        let send =
            self.host
                .send_mail_with(&tab, &mail.content, &mail.details, mail.delivery, &images);
        if for_session(pin, send)
            .await?
            .is_some_and(|answer| answer.journaled)
        {
            outbox.settle(&mail.id);
        }
        Ok(())
    }

    /// Watch alerts bypass both the report mailbox and SQLite.
    pub(super) async fn group_alert_home(&self, mail: &Mail) -> R<Option<String>> {
        if let Some(origin) = &mail.group_origin
            && self.hold_group_report(origin, mail)?.is_some()
        {
            return Ok(None);
        }
        self.group_mail_home(mail).await
    }

    /// A durable room turn takes this mail, or a departed member gets its current Home.
    /// A temporary failure must leave the entry in the outbox.
    pub(in crate::agentctl::service) async fn group_mail_home(
        &self,
        mail: &Mail,
    ) -> R<Option<String>> {
        let origin = mail
            .group_origin
            .as_ref()
            .ok_or_else(|| Fail::other("Missing group origin."))?;
        if self
            .group_followup(origin, &mail.id, &mail_text(mail))
            .await?
        {
            return Ok(None);
        }
        self.group_home(origin).map(Some)
    }

    /// Hands `mail` to the chat `session_path` on this computer. `wake`: like a routine's wake-up, the session is
    /// reached first (an asleep tab started, one no tab holds opened in the background) and the mail starts a turn,
    /// whatever its kind (`triggerTurn`, as an aside: an idle chat starts its turn, a running one reads it at its next
    /// step; a plain note would only be shown on an idle chat, re-review W2-1); otherwise it goes by its kind to the tab
    /// that holds the session, or is kept until one does.
    pub async fn mail_session(&self, session_path: &str, mail: Mail, wake: bool) {
        let home;
        let session_path = if mail.group_origin.is_some() && wake {
            match self.group_alert_home(&mail).await {
                Ok(None) => return,
                Ok(Some(chat)) => {
                    home = chat;
                    &home
                }
                Err(error) => {
                    eprintln!(
                        "[bots] group mail {} not delivered: {}",
                        mail.id,
                        error.message()
                    );
                    return;
                }
            }
        } else {
            session_path
        };
        let (tab, delivery) = if wake {
            let tab = match self.reach_chat(session_path, None).await {
                Ok(tab) => tab,
                Err(error) => {
                    eprintln!("[bots] could not reach {session_path}: {}", error.message());
                    None
                }
            };
            (tab, WAKING)
        } else {
            (
                self.chat_tab(session_path).map(|tab| tab.tab_id),
                delivery_for(mail.kind),
            )
        };
        self.mail_chat(session_path, tab, mail, delivery).await;
    }

    /// The tab of this computer that holds the chat `session_path` now.
    pub(super) fn chat_tab(&self, session_path: &str) -> Option<ControlTab> {
        let state = self.host.state();
        state
            .tabs
            .iter()
            .find(|tab| tab.session_path.as_deref() == Some(session_path) && tab.device.is_none())
            .cloned()
    }

    /// Wakes the chat `session_path`: an asleep tab is started, one no tab holds opens in the background (`handle`: of
    /// a chat made just now, which no journal names yet). Its tab, None while that one is still opening.
    pub(super) async fn reach_chat(
        &self,
        session_path: &str,
        handle: Option<&Value>,
    ) -> R<Option<String>> {
        let Some(tab) = self.host.reach_with(session_path, handle).await? else {
            return Ok(None);
        };
        // A tab can change sessions during reach. Follow the path in the latest snapshot, never a reused id. A newly
        // opened tab may not have appeared in the snapshot yet.
        Ok(self
            .chat_tab(session_path)
            .map(|held| held.tab_id)
            .or_else(|| {
                let state = self.host.state();
                (!state.tabs.iter().any(|row| row.tab_id == tab)).then_some(tab)
            }))
    }

    /// Hands `mail` to `tab`, which holds the chat `session_path`; with none it is kept for the tab that opens it.
    pub(super) async fn mail_chat(
        &self,
        session_path: &str,
        tab: Option<String>,
        mut mail: Mail,
        delivery: MailDelivery,
    ) {
        let details = session_mail_details(&mail, session_path);
        if let Some(tab) = tab {
            mail.to = tab.clone();
            if let Err(error) = self
                .host
                .mail(&tab, &mail_text(&mail), &details, delivery)
                .await
            {
                eprintln!(
                    "[bots] mail {} not handed over: {}",
                    mail.id,
                    error.message()
                );
            }
            return;
        }
        // No tab holds it yet: kept, and the outbox pass hands it to the tab that opens it.
        if let Some(outbox) = self.host.outbox() {
            outbox.keep(OutboxMail {
                id: mail.id.clone(),
                session_path: session_path.to_owned(),
                device: None,
                from: None,
                from_device: None,
                content: mail_text(&mail),
                details,
                delivery,
                attachments: None,
                attachments_corrupt: false,
                at: mail.at,
            });
        }
    }

    /// Startup/timer recovery visits a bounded number of chats, even when older ones stay offline.
    async fn drain_item_mail(&self) {
        for _ in 0..8 {
            let next = self.items().next_mail_session();
            match next {
                Ok(Some(session)) => self.deliver_item_mail(&session).await,
                Ok(None) => break,
                Err(error) => {
                    eprintln!("[items] cannot recover pending mail: {error}");
                    break;
                }
            }
        }
    }

    /// Serialize handoff and acknowledgement with retries and chat deletion, not the item store.
    pub(in crate::agentctl::service) async fn deliver_item_mail(&self, session: &str) {
        let _delivery = self.item_delivery.lock().await;
        if let Err(error) = self.hand_item_mail(session).await {
            eprintln!(
                "[items] mail for {session} still pending: {}",
                error.message()
            );
        }
    }

    async fn hand_item_mail(&self, session: &str) -> R<()> {
        // A reply or worker failure can wake the chat, but must not overtake older notes.
        let mut wake = self
            .items()
            .mail_wakes_session(session)
            .map_err(item_store_error)?;
        for _ in 0..8 {
            let Some(mail) = self.items().first_mail(session).map_err(item_store_error)? else {
                break;
            };
            let home;
            let recipient = if let Some(origin) = &mail.group_origin {
                if self.group_paused(origin) {
                    break;
                }
                let Some(chat) = self.group_mail_home(&mail).await? else {
                    self.items().ack_mail(&mail.id).map_err(item_store_error)?;
                    continue;
                };
                home = chat;
                home.as_str()
            } else {
                session
            };
            if self.host.holds(recipient, None) {
                break;
            }
            let tab = if mail.group_origin.is_some() || std::mem::take(&mut wake) {
                self.host.reach(recipient).await?
            } else {
                OutboxTabs { control: self }.tab_of(recipient, None)
            };
            let Some(tab) = tab else { break };
            // The item or its binding may have changed while the receiver opened.
            if self.host.holds(recipient, None)
                || self
                    .items()
                    .first_mail(session)
                    .map_err(item_store_error)?
                    .as_ref()
                    != Some(&mail)
            {
                break;
            }
            let details = session_mail_details(&mail, recipient);
            let answer = self
                .host
                .send_mail(&tab, &mail_text(&mail), &details, delivery_for(mail.kind))
                .await?;
            if !answer.is_some_and(|answer| answer.journaled) {
                break;
            }
            self.items().ack_mail(&mail.id).map_err(item_store_error)?;
        }
        Ok(())
    }

    // ---- what a bot chat's omp is told ------------------------------------------------------------------------------------

    /// A queued refresh must not keep a closed service's SQLite writer alive.
    pub fn schedule_bots_tick(&self) {
        self.schedule_bot_pass(true);
    }

    pub(super) fn schedule_bot_pass(&self, nudge: bool) {
        let service = std::sync::Arc::downgrade(&self.0);
        tokio::spawn(async move {
            if let Some(control) = service.upgrade().map(AgentControl)
                && !control.host.port().is_closed()
            {
                control.bot_pass(nudge).await;
            }
        });
    }

    /// One bot pass: chats seen with their files join their bot, and every bot chat's omp is handed its context when it
    /// changed. Passes never overlap; one asked meanwhile runs once more after.
    pub async fn bots_tick(&self) {
        self.bot_pass(true).await;
    }

    /// The normal child sweep needs a live opener. A restored worker can finish
    /// before Home has a tab. Share the sweep's grace period and per-turn receipt.
    async fn watch_failed_workers_without_home(&self) {
        let state = self.host.state();
        if !state.enabled {
            return;
        }
        let now = self.now();
        for tab in &state.tabs {
            let run = tab
                .last_run
                .as_ref()
                .filter(|run| matches!(run.stop_reason.as_str(), "error" | "aborted"));
            if run.is_none() && !matches!(tab.status, TabStatus::Error | TabStatus::Exited) {
                continue;
            }
            let Some(session) = tab.session_path.as_deref() else {
                continue;
            };
            if !tab.agent_worker
                || tab.hidden
                || tab.user_touched
                || tab.session_moved
                || tab.busy
                || tab.cut_off.is_some()
                || tab.reconnecting
                || tab.session_held
                || !tab.asks.is_empty()
                || tab.recovering()
                || tab.worker_startup().is_some()
                || self
                    .worker_opener(&state, tab)
                    .is_none_or(|opener| opener.tab.is_some())
            {
                continue;
            }
            let managed = {
                let bots = self.bots();
                let store = self.items();
                store
                    .bound_worker(None, Some(session))
                    .and_then(|(id, _)| store.get(id))
                    .map(|row| {
                        row.recovery_enabled(&bots, now)
                            && row.work.as_ref().is_some_and(|work| work.authorized())
                    })
            };
            if managed == Some(false) || (managed.is_none() && self.worker_group(tab).is_none()) {
                continue;
            }
            let facts = WatchFacts {
                turn: run.and_then(|run| run.id),
                failed: Some(
                    run.and_then(|run| run.error_message.as_deref())
                        .filter(|error| !error.trim().is_empty())
                        .or(tab.failure.as_deref())
                        .or_else(|| run.map(|run| run.stop_reason.as_str()))
                        .unwrap_or("Worker exited")
                        .to_owned(),
                ),
                now,
                failure_settle_ms: self.tuning.failure_settle_ms as f64,
                ..WatchFacts::default()
            };
            let tells = self
                .mem()
                .watched
                .entry(tab.tab_id.clone())
                .or_default()
                .step(&facts);
            for tell in tells {
                let Tell::Failed(reason) = tell else { continue };
                if managed.is_none() {
                    // A worker opened without an item has no board outbox. The follow-up itself
                    // keeps the receipt, including a paired host's lost reply.
                    let mut mail = Mail::new(
                        &format!("failed-{session}-{}", facts.turn.unwrap_or_default()),
                        &tab.tab_id,
                        tab.name(),
                        "",
                        MailKind::Blocked,
                        &reason,
                        now,
                    );
                    mail.group_origin = self.worker_group(tab);
                    if mail.group_origin.is_some() {
                        self.mail_session("", mail, true).await;
                    }
                } else if let Err(error) = self.worker_resume_failed(session, now, &reason) {
                    // The mail did not commit. Let the next pass try again.
                    self.mem().watched.remove(&tab.tab_id);
                    eprintln!("[items] worker failure not saved: {error}");
                }
            }
        }
    }

    async fn bot_pass(&self, nudge: bool) {
        if nudge {
            self.request_plan_check();
        }
        {
            let mut mem = self.mem();
            if mem.bot_ticking {
                mem.bot_tick_again = true;
                return;
            }
            mem.bot_ticking = true;
        }
        loop {
            self.observe_bots();
            self.sweep_once().await;
            // A merge or release can move refs without changing any tab or item.
            if nudge && self.items_feed.relock().landings.observed() {
                let control = self.clone();
                tokio::spawn(async move { control.refresh_board_landings().await });
            }
            // With no bot there is nothing to move, remember or feed, nor a context to carry the host line, whose read
            // goes through the heavy pool's files and the memory probe every 10 s (#757). The workers' and items'
            // part runs as before, and so does the routines' sync, which drops a removed bot's upkeep.
            let any_bot = !self.bots().all().is_empty();
            if any_bot {
                self.finish_moves().await;
                self.memory_pass().await;
            }
            self.settle_rooms().await;
            self.retry_followups().await;
            self.review_questions();
            if any_bot {
                self.watch_failed_workers_without_home().await;
                self.report_group_orphans().await;
            }
            self.reconcile_worker_exits(None).await;
            if let Err(error) = self.recover_released_workers() {
                eprintln!("[items] cannot recover released workers: {error}");
            }
            self.drain_item_mail().await;
            self.recover_queue().await;
            {
                let bots = self.bots();
                if let Ok(file) = bots.schedules_file() {
                    crate::schedules::sync_memory_upkeep(&file, bots.all());
                }
            }
            if any_bot {
                self.take_home_models().await;
                self.feed_bots().await;
                self.nudge_planned().await;
            }
            let mut mem = self.mem();
            if !mem.bot_tick_again {
                mem.bot_ticking = false;
                break;
            }
            mem.bot_tick_again = false;
        }
    }

    pub fn reopen_bot_chat(&self, cwd: &str, path: &str) {
        let mut bots = self.bots();
        if bots
            .of_folder(cwd)
            .is_some_and(|bot| bot.superseded_sessions.contains_key(path))
            && self.host.state().deleted_at_path(path, None).is_none()
            && !crate::sessions::deleted::has(path, None)
            && bots.observe_chat(cwd, path, true)
        {
            drop(bots);
            self.bots_changed();
        }
    }

    /// A tab on this computer whose folder is a bot's, seen with its session file, is that bot's chat (the first one its
    /// home); a tab a bot's chat opened (or was handed: its opener is the bot's home chat) is that bot's worker; an
    /// item's session link that names a tab names its session file once the tab has one.
    pub fn observe_bots(&self) {
        let since = crate::aimemory::value::iso(self.now().max(0.0) as u64);
        let mut changed = false;
        let state = {
            let mut bots = self.bots();
            bots.retry_save();
            // Re-read the host snapshot under the bots lock so a concurrent delete/forget_deleted
            // cannot be overwritten by a stale pre-lock tab snapshot.
            let state = self.host.state();
            for tab in state.tabs.iter().filter(|tab| tab.device.is_none()) {
                // A worker can run in its bot's own folder (worktree: false).
                // Its place is the worker pass below, including across a relaunch.
                if tab.agent_worker
                    || tab
                        .native_handle
                        .as_ref()
                        .is_some_and(ResumeHandle::is_worker)
                {
                    continue;
                }
                if let Some(path) = tab.session_path.as_deref().filter(|path| !path.is_empty())
                    && state.deleted_at_path(path, None).is_none()
                    && !crate::sessions::deleted::has(path, None)
                {
                    // Even a running snapshot may predate a switch. The pool
                    // reports actual starts and explicit opens via reopen_bot_chat.
                    changed |= bots.observe(&tab.cwd, path);
                }
            }
            // After restore the tab id may have been resolved by file alone; keep the recorded host's link.
            for tab in state.tabs.iter().filter(|tab| !tab.restored) {
                let Some(opener) = state.parent_of(&tab.tab_id).and_then(|id| {
                    state
                        .tabs
                        .iter()
                        .find(|entry| entry.tab_id == id && entry.device.is_none())
                }) else {
                    continue;
                };
                let Some(file) = tab
                    .opened_by_session
                    .as_ref()
                    .or(opener.session_path.as_ref())
                else {
                    continue;
                };
                changed |= bots.observe_worker(
                    None,
                    &tab.tab_id,
                    worker_seen(tab, Some(file), &since, None),
                );
            }
            state
        };
        changed |= self.settle_item_links(&state);
        if changed {
            self.bots_changed();
        } else {
            self.observe_items_v2(&state);
        }
    }

    /// The context each bot chat's omp is handed (`BotContext`), sent only when it differs from the last one that
    /// omp took; a tab whose omp is not up forgets what it was sent, so its next omp is told again.
    async fn feed_bots(&self) {
        #[cfg(test)]
        FEEDS.with(|feeds| feeds.set(feeds.get() + 1));
        crate::agentctl::service::sessions::queue::refresh_host_line();
        let state = self.host.state();
        let now = self.now();
        let bots: Vec<BotRecord> = self.bots().all().to_vec();
        let live: HashSet<String> = state.tabs.iter().map(|tab| tab.tab_id.clone()).collect();
        {
            let mut mem = self.mem();
            mem.bot_sent.retain(|tab, _| live.contains(tab));
            mem.bot_instructions.retain(|tab, _| live.contains(tab));
            mem.bot_first_asked.retain(|tab, _| live.contains(tab));
        }
        for tab in state.tabs.iter().filter(|tab| tab.device.is_none()) {
            let Some(bot) = bots
                .iter()
                .find(|bot| crate::agentctl::runtime::same_bot_cwd(&bot.folder, &tab.cwd))
            else {
                continue;
            };
            if !matches!(
                tab.status,
                TabStatus::Ready | TabStatus::Running | TabStatus::Waiting
            ) {
                self.mem().bot_sent.remove(&tab.tab_id);
                continue;
            }
            let first_run = first_run_home(bot, tab);
            if first_run && self.first_run_due(tab) {
                self.mem().bot_sent.remove(&tab.tab_id);
            }
            let context = bot_context(bot, &self.items(), &state, &tab.tab_id, now);
            let text = context.to_string();
            if self
                .mem()
                .bot_sent
                .get(&tab.tab_id)
                .is_some_and(|(lane, previous)| *lane == tab.lane_tab && *previous == text)
            {
                continue;
            }
            let answer = self
                .host
                .command(
                    &tab.tab_id,
                    &bot_command(bot, context),
                    Deadline::Ms(CONTEXT_MS),
                )
                .await;
            let Ok(answer) = answer else { continue };
            if answer.success {
                self.mem()
                    .bot_sent
                    .insert(tab.tab_id.clone(), (tab.lane_tab.clone(), text));
                let adoption = instruction_adoption(tab, answer.data.as_ref());
                let before = self
                    .mem()
                    .bot_instructions
                    .insert(tab.tab_id.clone(), adoption);
                if adoption == PENDING_NEXT_SESSION && before != Some(adoption) {
                    eprintln!(
                        "[bots] {}: {}'s changed rules take effect in the chat's next conversation ({PENDING_NEXT_SESSION})",
                        tab.tab_id, bot.name
                    );
                }
                if first_run && let Some(facts) = ChatFacts::of(answer.data.as_ref()) {
                    self.first_run_seen(bot, tab, facts).await;
                }
                continue;
            }
            let error = answer.error.clone().unwrap_or_default();
            // An omp or bridge without bots: said once, and never asked again for the same context.
            if answer.code.as_deref() == Some("unsupported_omp")
                || error.contains("Unknown bridge method")
                || error.contains("Unknown command")
            {
                let first = self.mem().bot_unsupported.insert(tab.tab_id.clone());
                if first {
                    eprintln!("[bots] {} cannot take its bot context: {error}", tab.tab_id);
                }
                self.mem()
                    .bot_sent
                    .insert(tab.tab_id.clone(), (tab.lane_tab.clone(), text));
            }
        }
    }

    // ---- the tool and the owner's requests ---------------------------------------------------------------------------

    /// Bot and group creation and invitations share the session management switch and the owner's card.
    pub(super) async fn confirm_bot_change(
        &self,
        caller: &ControlTab,
        title: &str,
        message: &str,
        details: &[(&str, &str)],
    ) -> R<BotConsent> {
        let state = self.host.state();
        if state.manage_enabled {
            return Ok(BotConsent::Managed);
        }
        let mut params = details.to_vec();
        params.push((
            "caller",
            if caller.title.is_empty() {
                "—"
            } else {
                &caller.title
            },
        ));
        let confirmed = self
            .host
            .confirm(
                &caller.tab_id,
                &state.text(title, &[]),
                &state.text(message, &params),
            )
            .await?;
        Ok(if confirmed {
            BotConsent::Confirmed
        } else {
            BotConsent::Declined
        })
    }

    /// `momo_bot`.
    pub async fn bot_tool(
        &self,
        caller: &ControlTab,
        tabs: &[ControlTab],
        args: BotArgs,
    ) -> R<String> {
        if let Some(device) = args.device.as_deref() {
            if args.action != "list" {
                return fail("Only list takes a device.");
            }
            if let Some(host) = self.online_device(device)? {
                return self.paired_bots_text(&host);
            }
        }
        // From a bot's own chat the bot may go unnamed.
        let own = || {
            self.bot_of_folder(&caller.cwd)
                .filter(|_| caller.device.is_none())
        };
        let wanted = || -> R<BotRecord> {
            match args.bot.as_deref().filter(|bot| !bot.trim().is_empty()) {
                Some(key) => self.bot_named(key),
                None => match own() {
                    Some(bot) => Ok(bot),
                    None => fail(format!("{} needs bot (its name or id).", args.action)),
                },
            }
        };
        match args.action.as_str() {
            "restart_self" => {
                if args
                    != (BotArgs {
                        action: args.action.clone(),
                        ..BotArgs::default()
                    })
                {
                    return fail("restart_self takes no arguments besides action.");
                }
                let _lifecycle = self.bot_moves.read().await;
                let (Some(bot), Some(path), Some(lane)) =
                    (own(), &caller.session_path, &caller.lane_tab)
                else {
                    return fail("Only a live bot chat can restart itself.");
                };
                if !caller.status.is_up()
                    || caller.viewing
                    || caller.agent_worker
                    || caller.bot_chat_id.as_ref().is_some_and(|id| id != &bot.id)
                    || !bot.has_session(path)
                    || bot.moving.is_some()
                    || self.host.state().deleted_at_path(path, None).is_some()
                    || self.worker_revoked(caller)
                    || self.native_worker(caller)
                {
                    return fail("Only the active bot chat can restart itself.");
                }
                self.refuse_paused(caller)?;
                self.host.ask::<()>("bots.restartSelf", json!({
                    "tabId":caller.tab_id, "laneTab":lane, "sessionPath":path, "botId":bot.id,
                })).await?;
                Ok("Restart requested for this chat. The current turn will end.".into())
            }
            "create" => {
                let name = args.name.as_deref().unwrap_or("").trim().to_owned();
                if self
                    .confirm_bot_change(caller, "botTitle", "botMessage", &[("name", &name)])
                    .await?
                    == BotConsent::Declined
                {
                    return Ok(
                        "The user declined the bot. Do not ask again unless they tell you to."
                            .to_owned(),
                    );
                }
                let bot = self.create_bot(&name, args.folder.as_deref(), args.model.as_deref())?;
                Ok(format!(
                    "Made the bot {} in {} (id {}). It has no chat yet: a session opened in that folder is its home chat, and the owner writes first.",
                    bot.name, bot.folder, bot.id
                ))
            }
            // A bot the owner may make (Orca's `bot create --offer`): the chat draws it as a card with Create bot,
            // and nothing is made until the owner presses it.
            "offer" => {
                let name = args.name.as_deref().unwrap_or("").trim();
                if name.is_empty() {
                    return fail("offer needs name.");
                }
                if self.bot_named(name).is_ok() {
                    return fail(format!("A bot named {name} already exists."));
                }
                Ok(format!(
                    "Offered the bot {name}: the owner sees a card with Create bot in this chat. Nothing is made until they press it; do not create it yourself."
                ))
            }
            "list" => Ok(self.bots_text()),
            "home_chat" | "new_chat" => {
                let home = self.open_home_chat(&wanted()?.id).await?;
                Ok(home["path"].as_str().unwrap_or_default().to_owned())
            }
            "workers" => {
                let Some(bot) = own() else {
                    return fail("Worker lists belong to a bot's own chat.");
                };
                // None: a paired computer that could not be asked which of its sessions agents may see.
                let mut visible_paths = HashMap::new();
                let mut unconfirmed = None;
                let mut notices: Vec<String> = Vec::new();
                let mut rows = Vec::new();
                for worker in &bot.workers {
                    let tab = worker_tab(worker, tabs);
                    if tab.is_some_and(|tab| self.refuse_hidden(tab, caller).is_err()) {
                        continue;
                    }
                    if worker.device.is_some() || tab.is_none() {
                        let paths = match visible_paths.entry(worker.device.as_deref()) {
                            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                            std::collections::hash_map::Entry::Vacant(entry) => {
                                let stored = self
                                    .host
                                    .stored_rows(worker.device.as_deref(), None, true)
                                    .await;
                                entry.insert(match stored {
                                    Ok(stored) => Some(
                                        stored
                                            .into_iter()
                                            .filter(|row| !row.hidden && row.bot_chat_id.is_none())
                                            .map(|row| row.path)
                                            .collect::<HashSet<_>>(),
                                    ),
                                    Err(error)
                                        if worker.device.is_some() && link_refused(&error) =>
                                    {
                                        let state = self.host.state();
                                        let notice = unlisted_workers_notice(
                                            worker
                                                .device
                                                .as_deref()
                                                .and_then(|id| state.device(id))
                                                .map(|device| device.name.as_str()),
                                        );
                                        if !notices.contains(&notice) {
                                            notices.push(notice);
                                        }
                                        unconfirmed.get_or_insert(error);
                                        None
                                    }
                                    Err(error) => return Err(error),
                                })
                            }
                        };
                        let Some(paths) = paths else {
                            continue;
                        };
                        let path = tab
                            .and_then(|tab| tab.session_path.as_deref())
                            .unwrap_or(&worker.session);
                        // A closed worker retains its provider id. A similarly
                        // named journal on another computer cannot vouch for it.
                        let reference = if let Some(tab) = tab {
                            super::auto::stored_session_ref(tab, path)
                        } else if let Some(fate) = self.fates().of(path, worker.device.as_deref()) {
                            if fate.session.hidden || fate.state == FateState::Deleted {
                                continue;
                            }
                            native_history_ref(path, fate.session.native_handle.as_ref())
                        } else {
                            None
                        };
                        if !paths.contains(reference.as_deref().unwrap_or(path)) {
                            continue;
                        }
                    }
                    let mut row = worker_json(worker, tabs, None);
                    row.as_object_mut().unwrap().remove("openedBySession");
                    rows.push(row);
                }
                match unconfirmed {
                    None => Ok(json!(rows).to_string()),
                    // An empty list would read as "no workers".
                    Some(error) if rows.is_empty() => Err(error),
                    Some(_) => Ok(
                        json!({ "partial": true, "notices": notices, "workers": rows }).to_string(),
                    ),
                }
            }
            "pause" | "resume" => {
                let bot = wanted()?;
                let paused = args.action == "pause";
                self.set_paused(&bot.id, paused).await?;
                Ok(if paused {
                    format!(
                        "Paused the bot {}: messages to it are refused and its mail is held until it is resumed.",
                        bot.name
                    )
                } else {
                    format!(
                        "Resumed the bot {}: its held mail is handed over.",
                        bot.name
                    )
                })
            }
            "set" => {
                let bot = wanted()?;
                let reach = match &args.reach {
                    None => None,
                    Some(names) => Some(self.device_ids(names)?),
                };
                let changed = self.edit_bot(&bot.id, reach, false, |record| {
                    if let Some(model) = &args.model {
                        record.model =
                            Some(model.trim().to_owned()).filter(|model| !model.is_empty());
                    }
                    if let Some(auto) = args.auto_approve {
                        record.auto_approve = auto;
                    }
                    if let Some(days) = args.stale_days {
                        record.stale_days = (days > 0.0).then_some(days);
                    }
                })?;
                Ok(format!(
                    "The bot {}: model {}, auto-approve {}, stale after {}, additional device access {}.",
                    changed.name,
                    changed.model.as_deref().unwrap_or("omp's default"),
                    if changed.auto_approve { "on" } else { "off" },
                    changed
                        .stale_days
                        .map_or_else(|| "never".to_owned(), |days| format!("{days} day(s)")),
                    if changed.all_paired == Some(true) {
                        "paired computers".to_owned()
                    } else if changed.reach.is_empty() {
                        "this computer only".to_owned()
                    } else {
                        changed.reach.join(", ")
                    }
                ))
            }
            // The owner's rename in Settings, for an agent: a folder in the bots folder follows the new name.
            "rename" => {
                let bot = wanted()?;
                let name = args.name.as_deref().unwrap_or("").trim();
                if name.is_empty() {
                    return fail("rename needs name.");
                }
                let (renamed, folder) = self.rename_bot(&bot, name).await?;
                Ok(format!(
                    "Renamed the bot {} to {}. {folder}",
                    bot.name, renamed.name
                ))
            }
            "memory_tidy" => {
                let _lifecycle = self.bot_moves.read().await;
                let Some(bot) = own() else {
                    return fail("Only a bot's own chat can tidy its memory.");
                };
                let changes = args
                    .changes
                    .unwrap_or_default()
                    .into_iter()
                    .map(tidy_change)
                    .collect::<R<Vec<_>>>()?;
                self.memory_tidy(&bot, changes)
            }
            "hand" => {
                if self.host.state().parent_of(&caller.tab_id).is_some() {
                    return fail(
                        "A worker cannot hand work to a bot. Report to your opener instead.",
                    );
                }
                let bot = wanted()?;
                let (Some(session), Some(text)) = (args.session.as_deref(), args.text.as_deref())
                else {
                    return fail("hand needs session and text.");
                };
                let target = self
                    .open(
                        tabs,
                        session,
                        caller,
                        "hand to a bot",
                        OpenOptions::default(),
                    )
                    .await?;
                self.hand_to(&bot, &target, text).await
            }
            "connectors" | "reply" | "offer_connector" => {
                self.connector_tool(
                    caller,
                    &args.action,
                    args.to.as_deref(),
                    args.text.as_deref(),
                    args.service.as_deref(),
                )
                .await
            }
            other => fail(format!("momo_bot has no action {other}.")),
        }
    }

    /// Changes a bot and tells main.
    pub fn change_bot(&self, id: &str, change: impl FnOnce(&mut BotRecord)) -> R<BotRecord> {
        self.edit_bot(id, None, false, change)
    }

    fn edit_bot(
        &self,
        id: &str,
        reach: Option<Vec<String>>,
        owner: bool,
        change: impl FnOnce(&mut BotRecord),
    ) -> R<BotRecord> {
        let bot = match reach {
            Some(reach) => self
                .bots()
                .change_reach(id, reach, owner, change)
                .map_err(super::super::fail::Fail::other)?,
            None => self.bots().change(id, change),
        };
        let Some(bot) = bot else {
            return fail("That bot is gone.");
        };
        self.bots_changed();
        Ok(bot)
    }

    /// Paired devices by name or id, as their ids.
    fn device_ids(&self, names: &[String]) -> R<Vec<String>> {
        let mut ids = Vec::new();
        for name in names {
            if let Some(device) = self.device(name)?
                && !ids.contains(&device.id)
            {
                ids.push(device.id);
            }
        }
        Ok(ids)
    }

    /// List just the names and ids the paired host already shared.
    fn paired_bots_text(&self, host: &ControlDevice) -> R<String> {
        let across = self.across();
        let Some(bots) = across.copies.current_bots(&host.id) else {
            return fail(format!(
                "No current bot list from {}. Try again later.",
                host.name
            ));
        };
        if bots.is_empty() {
            return Ok(format!("No bots on {}.", host.name));
        }
        let mut lines = vec![format!("Bots on {}:", host.name)];
        for (id, name) in bots {
            lines.push(format!("- {name} (id {id})"));
        }
        Ok(lines.join("\n"))
    }

    /// What `momo_bot list` says.
    fn bots_text(&self) -> String {
        let now = self.now();
        let bots: Vec<BotRecord> = self.bots().all().to_vec();
        if bots.is_empty() {
            return "No bots yet. momo_bot {\"action\":\"create\",\"name\":…} makes one."
                .to_owned();
        }
        let items = self.items();
        let mut lines = vec!["Bots:".to_owned()];
        for bot in &bots {
            let (open, needs) = items.bot_open(&bot.id).fold((0, 0), |(n, waiting), item| {
                (
                    n + 1,
                    waiting + usize::from(item.status == "needs_you" && !item.snoozed(now)),
                )
            });
            lines.push(format!(
                "- {} (id {}) in {}; home chat {}{}; {open} open item(s), {needs} waiting on the owner{}",
                bot.name,
                bot.id,
                bot.folder,
                bot.home.as_deref().unwrap_or("none yet"),
                if bot.paused { "; paused" } else { "" },
                specialty(Path::new(&bot.folder))
                    .map_or_else(String::new, |said| format!("; {said}"))
            ));
        }
        lines.join("\n")
    }

    /// The pinned backend, the home tab's backend, then the account pool. A known backend must support this
    /// restricted turn before waking the session.
    pub fn upkeep_backend(
        &self,
        bot: &BotRecord,
        session: Option<&str>,
    ) -> R<Option<crate::agent::BackendId>> {
        let backend = bot
            .backend
            .or_else(|| {
                let session = session?;
                self.host
                    .state()
                    .tabs
                    .iter()
                    .find(|tab| {
                        tab.device.is_none() && tab.session_path.as_deref() == Some(session)
                    })?
                    .backend
            })
            .or_else(|| {
                let profile = self.bots().profile()?.to_owned();
                bot.effective_backend(
                    crate::agent::default_backend::selected_agent_backend(profile.to_str()?),
                    &crate::accounts::AccountRegistry::load_accounts_readonly(&profile),
                    Some(&crate::accounts::AccountRegistry::load_orchestration_readonly(&profile)),
                )
            });
        if let Some(backend) = backend {
            crate::agent::registry::preflight(
                backend,
                &crate::agent::RequiredCapabilities::none()
                    .with(crate::agent::HarnessCapability::MemoryUpkeep),
                crate::agent::registry::DEFAULT_PREFERENCE_ORDER
                    .iter()
                    .copied(),
            )
            .map_err(|gap| Fail::Other {
                message: format!(
                    "Memory upkeep for {} did not start: {}",
                    bot.name,
                    gap.message()
                ),
                code: Some(crate::agent::CapabilityGap::CODE.into()),
            })?;
        }
        Ok(backend)
    }

    /// Hands `target` to `bot`: the bot's home chat becomes its opener, and `text` goes to it as a message from the bot.
    pub async fn hand_to(&self, bot: &BotRecord, target: &ControlTab, text: &str) -> R<String> {
        // The home chat may need to be opened first (a network wait on a paired host or a slow window): that wait
        // runs without the bot lock, so other bots' Homes and lifecycle calls are not held behind it. The bot and its
        // home are checked again under the lock once it returns.
        let mut reached = false;
        let (assignment, bot, home_tab) = loop {
            let assignment = self.bot_moves.write().await;
            let bot = self.bot_named(&bot.id)?;
            let Some(home) = bot.home.clone() else {
                return fail(format!(
                    "The bot {} has no home chat yet: open a session in {} first.",
                    bot.name, bot.folder
                ));
            };
            if bot.paused {
                return fail(format!("The bot {} is paused", bot.name));
            }
            if target.device.is_none() && target.session_path.as_deref() == Some(home.as_str()) {
                return fail("A bot's home chat cannot be handed to it.");
            }
            let holder = |state: &super::super::host::HostState| {
                state
                    .tabs
                    .iter()
                    .find(|tab| {
                        tab.session_path.as_deref() == Some(home.as_str()) && tab.device.is_none()
                    })
                    .cloned()
            };
            if let Some(tab) = holder(&self.host.state()) {
                break (assignment, bot, tab);
            }
            if reached {
                return fail(format!(
                    "The home chat of the bot {} did not open.",
                    bot.name
                ));
            }
            drop(assignment);
            reached = true;
            self.host.reach(&home).await?;
            if self
                .host
                .wait_for(Some(self.tuning.close_wait_ms.max(5_000)), holder)
                .await
                .is_none()
            {
                return fail(format!(
                    "The home chat of the bot {} did not open.",
                    bot.name
                ));
            }
        };
        let home = bot.home.as_deref().unwrap_or_default();
        let state = self.host.state();
        let Some(target) = state.tabs.iter().find(|tab| {
            tab.tab_id == target.tab_id
                && tab.device == target.device
                && tab.session_path == target.session_path
        }) else {
            return fail("That session is no longer in the selected tab.");
        };
        // What the message below would be refused for is asked before the session changes hands.
        self.refuse_hidden(target, &home_tab)?;
        self.refuse_paused(target)?;
        if target.drafting {
            return fail(format!(
                "The user is typing in \"{}\": nothing was handed. Try again once they sent or cleared it.",
                target.name()
            ));
        }
        let since = crate::aimemory::value::iso(self.now().max(0.0) as u64);
        let changed = self
            .bots()
            .hand_worker(
                &bot.id,
                &target.tab_id,
                worker_seen(target, Some(home), &since, Some(WorkerOrigin::Handed)),
            )
            .map_err(super::super::fail::Fail::other)?;
        if changed {
            self.bots_changed();
        }
        self.host
            .set_opener(&target.tab_id, &home_tab.tab_id)
            .await?;
        drop(assignment);
        let receipt = self
            .send(
                &home_tab,
                target,
                &SendArgs {
                    session: target.tab_id.clone(),
                    message: text.to_owned(),
                    ..SendArgs::default()
                },
            )
            .await?;
        Ok(format!(
            "Handed \"{}\" to the bot {}. {receipt}",
            target.name(),
            bot.name
        ))
    }

    /// A paired device's `bot:<name>@<this computer>`: the bot's home chat on its authenticated link.
    pub fn bot_home(
        &self,
        name: &str,
        device: &str,
        _device_name: Option<&str>,
        _from_bot: bool,
    ) -> R<Value> {
        if device.is_empty() {
            return fail("A paired computer must identify itself.");
        }
        let bot = self.bot_named(name)?;
        let home = Self::message_home(&bot)?;
        let profile = self.bots().profile().map(Path::to_owned);
        let state = self.host.state();
        // The Home may predate homeHandle. Only recover a handle for this
        // registered conversation, never another chat in the same folder.
        let mut handle = bot
            .home_handle
            .as_ref()
            .filter(|h| names_home(h, home))
            .cloned()
            .or_else(|| {
                let profile = profile.as_deref()?;
                super::bot_home::stored_native(profile, &bot, home)
            });
        if let Some(h) = &mut handle {
            h.cwd = Some(bot.folder.clone().into());
        }
        let path = handle.as_ref().map_or(home, |h| &h.native_id);
        if [home, path]
            .iter()
            .any(|p| state.deleted_at_path(p, None).is_some())
        {
            return fail("This bot conversation was deleted.");
        }
        let hidden = state
            .prefs_file
            .as_deref()
            .map(crate::sessions::ipc::peer::hidden_paths)
            .transpose()
            .map_err(|e| Fail::other(e.message))?
            .unwrap_or_default();
        if hidden
            .iter()
            .any(|p| same_home(p, home) || same_home(p, path))
            || state.tabs.iter().any(|tab| {
                tab.device.is_none()
                    && tab.hidden
                    && tab
                        .session_path
                        .as_deref()
                        .is_some_and(|p| same_home(p, path))
            })
            || profile
                .as_deref()
                .zip(handle.as_ref())
                .is_some_and(|(dir, h)| crate::sessions::agent_journal_hidden(dir, &hidden, h))
        {
            return fail("The user hid that session from other agents.");
        }
        let mut answer = json!({ "path": path, "name": bot.name });
        if let Some(handle) = handle {
            answer["resumeHandle"] = json!(handle);
        }
        Ok(answer)
    }

    /// The paired transport authenticates senders. A paused bot still takes no new messages.
    pub(super) fn takes_messages(bot: &BotRecord) -> R<()> {
        if bot.paused {
            return fail(format!("The bot {} is paused", bot.name));
        }
        Ok(())
    }

    /// Membership and hosted Home operations still require the bot's extra device grant.
    pub(in crate::agentctl::service) fn check_peer_access(
        bot: &BotRecord,
        device: &str,
        device_name: Option<&str>,
    ) -> R<()> {
        if !takes_from(bot, device) {
            return fail(format!(
                "This bot does not allow this operation from {}",
                device_name.unwrap_or(device)
            ));
        }
        Self::takes_messages(bot)
    }

    pub(super) fn message_home(bot: &BotRecord) -> R<&str> {
        Self::takes_messages(bot)?;
        match bot.home.as_deref() {
            Some(home) => Ok(home),
            None => fail(format!("The bot {} has no home chat yet.", bot.name)),
        }
    }

    /// A peer must pass the same pause and visibility checks before any wake or account change.
    /// Repair on the owning host. The caller then joins the verified replacement through tab.open.
    pub async fn message_bot_home(
        &self,
        name: &str,
        device: &str,
        device_name: Option<&str>,
        from_bot: bool,
    ) -> R<Value> {
        let home = self.bot_home(name, device, device_name, from_bot)?;
        let bot = self.bot_named(name)?;
        let chat = home["path"]
            .as_str()
            .ok_or_else(|| Fail::Tool("Bot conversation unavailable".into()))?;
        if bot.home.as_deref() != Some(chat) {
            return fail("The bot's home changed. Send the message again.");
        }
        if let Some(handle) = self.chat_handle(&bot, chat)
            && self.needs_selection(&bot, &handle)?
        {
            self.bot_tab(name).await?;
            return self.bot_home(name, device, device_name, from_bot);
        }
        Ok(home)
    }

    /// `bot:<name>` on this computer. Only wake its exact Home and follow a confirmed
    /// account switch. Never use the Home allocator, which can choose a different chat.
    pub async fn bot_tab(&self, name: &str) -> R<ControlTab> {
        let bot = self.bot_named(name)?;
        let Some(home) = bot.home.clone() else {
            return fail(format!(
                "The bot {} has no home chat yet: the owner opens one in {} first.",
                bot.name, bot.folder
            ));
        };
        if self.host.state().deleted_at_path(&home, None).is_some()
            || crate::sessions::deleted::has(&home, None)
        {
            return fail("This bot conversation was deleted.");
        }
        let held = self.chat_tab(&home);
        if let Some(tab) = held
            .as_ref()
            .filter(|tab| tab.busy || super::room_runs::goes_on(tab))
        {
            return Ok(tab.clone());
        }
        let handle = self.room_resume(&bot, &home)?;
        let reached = if let Some(tab) = held.filter(|tab| tab.status != TabStatus::Asleep) {
            Some(tab.tab_id)
        } else {
            self.reach_bot_chat(&home, handle.as_ref()).await?
        };
        let wait = self.tuning.close_wait_ms.max(5_000);
        let tab = if reached.is_some() {
            reached
        } else {
            self.host
                .wait_for(Some(wait), |state| {
                    state
                        .tabs
                        .iter()
                        .find(|tab| {
                            tab.device.is_none()
                                && tab.session_path.as_deref() == Some(&home)
                                && tab.status != TabStatus::Asleep
                        })
                        .map(|tab| tab.tab_id.clone())
                })
                .await
        };
        let chat = self
            .take_group_model(&bot.id, home.clone(), tab.as_deref())
            .await?
            .unwrap_or(home);
        let belongs = |state: &super::super::host::HostState| {
            state
                .tabs
                .iter()
                .find(|tab| {
                    tab.device.is_none()
                        && tab.session_path.as_deref() == Some(&chat)
                        && tab.status != TabStatus::Asleep
                })
                .cloned()
        };
        let opened = self.host.wait_for(Some(wait), belongs).await;
        match opened {
            Some(tab) if self.bot_named(&bot.id)?.home.as_deref() == Some(&chat) => Ok(tab),
            _ => fail(format!(
                "The home chat of the bot {} did not open.",
                bot.name
            )),
        }
    }

    /// `bot:<name>` (this computer's bot, else the one paired computer whose bot has that name, as a reply to a bot
    /// that wrote from there names it) or `bot:<name>@<device>` (a paired computer's): the tab of the bot's home chat, a message to which is the ask.
    pub async fn bot_target(
        &self,
        caller: &ControlTab,
        tabs: &[ControlTab],
        address: &str,
    ) -> R<ControlTab> {
        let (name, device) = match address.rsplit_once('@') {
            Some((name, device)) => (name, Some(device)),
            None => (address, None),
        };
        let device = match device {
            Some(device) => self.device(device)?,
            None => self.paired_bot_host(name)?,
        };
        let Some(device) = device else {
            return self.bot_tab(name).await;
        };
        let device = self.reach(device).await?;
        let from_bot = super::super::messages::sender(&self.bots(), caller)
            .1
            .is_some();
        let home = self.host.bot_home(&device.id, name, from_bot).await?;
        let target =
            match ControlTab::delivery_holder(tabs.iter().filter(|tab| holds_home(tab, &home)))
                .map_err(|why| Fail::Tool(why.into()))?
            {
                Some(tab) => tab.clone(),
                None => {
                    // tab.open on the authenticated host joins a live holder or
                    // resumes this exact Home, even before its first index row.
                    let joined = self
                        .join_resolved(caller, &home, home.native_handle.clone())
                        .await?;
                    if joined.viewing {
                        self.remember_joined(caller, &joined);
                    }
                    if joined.device != home.device
                        || (joined
                            .session_path
                            .as_deref()
                            .is_some_and(|p| !p.is_empty())
                            && !holds_home(&joined, &home))
                    {
                        return fail("The paired tab no longer holds this bot's home chat.");
                    }
                    joined
                }
            };
        if target.tab_id == caller.tab_id {
            return fail("You cannot send to your own session with this tool.");
        }
        Ok(target)
    }

    /// Revalidate against the original host only. Never resolve a device by
    /// display name again, spawn a tab, or pick among several possible holders.
    pub(in crate::agentctl::service) async fn attachment_home(
        &self,
        caller: &ControlTab,
        original: &ControlTab,
        address: &str,
    ) -> R<ControlTab> {
        let refused =
            || Fail::Tool("Not sent: the paired bot's home chat could not be confirmed.".into());
        let device = original
            .device
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or_else(refused)?;
        let path = original
            .session_path
            .as_deref()
            .filter(|p| !p.is_empty() && !crate::agent::journal::is_pending_native_id(p))
            .ok_or_else(refused)?;
        let address = address.strip_prefix("bot:").ok_or_else(refused)?;
        let name = address.rsplit_once('@').map_or(address, |(name, _)| name);
        let from_bot = super::super::messages::sender(&self.bots(), caller)
            .1
            .is_some();
        let home = self.host.bot_home(device, name, from_bot).await?;
        let state = self.host.state();
        if !state.enabled
            || state.deleted_at_path(path, Some(device)).is_some()
            || state
                .device(device)
                .is_none_or(|d| d.state != DeviceState::Online)
            || !state.tabs.iter().any(|t| caller.pin().held_by(t))
            || self.worker_revoked(caller)
            || self.stopping(&caller.tab_id)
            || !holds_home(original, &home)
        {
            return Err(refused());
        }
        let mut holders = state.tabs.iter().filter(|t| holds_home(t, &home));
        let current = holders.next().ok_or_else(refused)?;
        self.refuse_hidden(current, caller)?;
        if holders.next().is_some()
            || current.tab_id == caller.tab_id
            || current.session_path != original.session_path
            || current.reconnecting
            || current.bot_chat_id != original.bot_chat_id
        {
            return Err(refused());
        }
        if current.tab_id == original.tab_id {
            if !original.pin().held_by(current) {
                return Err(refused());
            }
        } else if state.tabs.iter().any(|t| t.tab_id == original.tab_id)
            || !current.status.is_up()
            || current.setup_pending
        {
            return Err(refused());
        }
        Ok(current.clone())
    }

    /// For `bot:<name>` with no bot of that name here: the paired computer whose bot it is, when exactly one has it.
    fn paired_bot_host(&self, name: &str) -> R<Option<ControlDevice>> {
        if self.bots().find(name).is_some() {
            return Ok(None);
        }
        let hosts = self.across().copies.hosts_of_bot(name);
        match hosts.as_slice() {
            [] => Ok(None),
            [(id, label)] => match self.host.state().device(id).cloned() {
                Some(device) => Ok(Some(device)),
                None => fail(format!(
                    "The bot {name} is on {label}, which is no longer paired with this computer."
                )),
            },
            many => fail(format!(
                "Bots named {name} are on several paired computers ({}): name one as bot:{name}@<computer>.",
                many.iter()
                    .map(|(_, label)| label.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        }
    }

    /// Service-wide, opt-in diagnostics. Only the native owner IPC reads this snapshot.
    /// Keep it out of bot rosters, change notifications and paired host commands.
    pub(crate) fn decision_trace_snapshot(&self, after: u64) -> Value {
        let records = self.decision_trace_since(after);
        json!({"enabled": self.decisions.get().is_some(), "records": records})
    }

    /// The owner's `BotsRequest` (Settings, the Bots page): the state after it. A change to a paired host's bot or item
    /// (one its copy holds, `bots_share`) goes to that host, which makes it; nothing of it is written here.
    pub async fn bots_command(&self, mut request: Value) -> R<Value> {
        // Old clients can still ask for a new chat. Never forward that flag to an older host.
        if request["action"] == "homeChat" {
            request["newChat"] = json!(false);
        }
        if request["action"] == "createModels" {
            let Some(caller) = request["callerTabId"].as_str() else {
                return fail("Select an open session to read the bot's models.");
            };
            let wanted = match request.get("device") {
                None => "local",
                Some(Value::String(id)) if self.host.state().device(id).is_some() => id,
                Some(_) => return fail("Select a paired computer by its id."),
            };
            let response = self
                .rpc_on(caller, wanted, &json!({"type":"get_model_roles"}))
                .await?;
            if !response.success {
                return fail(
                    response
                        .error
                        .as_deref()
                        .unwrap_or("Could not read model roles."),
                );
            }
            return match response.data {
                Some(data) => Ok(data),
                None => fail("The computer returned no model roles."),
            };
        }
        if request["action"].as_str().is_some_and(is_room_action) {
            return self.room_command(request).await;
        }
        if matches!(
            request["action"].as_str(),
            Some("update" | "deletePreview" | "delete" | "file" | "memoryHistory" | "access")
        ) {
            // Profiles can be copied between computers. Keep the selected host pinned even
            // if a roster push arrives between showing the confirmation and submitting it.
            let device = match request.as_object_mut().and_then(|map| map.remove("device")) {
                Some(Value::Null) => None,
                Some(Value::String(id)) if !id.is_empty() => Some(id),
                Some(_) => return fail("Select the computer whose bot you are changing."),
                None => {
                    // Older viewers only supplied an id. Accept it only when unambiguous.
                    let id = request["id"].as_str().unwrap_or_default();
                    let local = self.bots().all().iter().any(|bot| bot.id == id);
                    let across = self.across();
                    let mut owners = across.copies.owners(Kind::Bots, id);
                    let first = owners.next();
                    if first.is_some() && (local || owners.next().is_some()) {
                        return fail("Select the computer whose bot you are changing.");
                    }
                    first.map(str::to_owned)
                }
            };
            return match device {
                Some(device) => self.bots_command_on(&device, request).await,
                None => self.own_bots_command(request, None).await,
            };
        }
        if matches!(request["action"].as_str(), Some("item" | "itemBatch")) {
            let device = request.as_object_mut().and_then(|map| map.remove("device"));
            if request["action"] == "itemBatch" {
                validate_item_batch(&request)?;
                if device.is_none() {
                    return fail("Select the computer whose items you are changing.");
                }
            }
            if let Some(device) = device {
                return match device {
                    Value::Null => self.own_bots_command(request, None).await,
                    Value::String(id) if !id.is_empty() => self.bots_command_on(&id, request).await,
                    _ => fail("Select the computer whose items you are changing."),
                };
            }
        }
        if matches!(
            request["action"].as_str(),
            Some("create" | "createFolder" | "homeChat" | "stopWorker" | "learning")
        ) && let Some(device) = request.as_object_mut().and_then(|map| map.remove("device"))
        {
            return match device {
                Value::Null
                    if matches!(request["action"].as_str(), Some("stopWorker" | "learning")) =>
                {
                    self.own_bots_command(request, None).await
                }
                Value::String(id) if !id.is_empty() => self.bots_command_on(&id, request).await,
                _ => fail("Select a connected computer."),
            };
        }
        if let Some(answer) = self.package_command_across(&mut request).await? {
            return Ok(answer);
        }
        match self.bots_owner(&request) {
            Some(device) => self.bots_command_on(&device, request).await,
            None => self.own_bots_command(request, None).await,
        }
    }

    /// The paired host whose bot (`itemsOpened`, `connect`, …) or item (`item`) the request
    /// names, when it is not this computer's.
    pub(super) fn bots_owner(&self, request: &Value) -> Option<String> {
        let kind = match request.get("action").and_then(Value::as_str)? {
            "itemsOpened" | "stopWorker" | "kickoff" | "handTo" | "connect" | "disconnect"
            | "export" => Kind::Bots,
            "item" => Kind::Items,
            _ => return None,
        };
        let id = match request.get("id").and_then(Value::as_str) {
            Some(id) => id,
            None => request.get("ids")?.as_array()?.first()?.as_str()?,
        };
        let mine = match kind {
            Kind::Bots => self.bots().all().iter().any(|bot| bot.id == id),
            Kind::Items => self
                .items()
                .get(id)
                .is_some_and(|item| item.visible_at(self.now())),
        };
        if mine {
            return None;
        }
        self.across().copies.owner(kind, id)
    }

    /// The owner's change to a bot of paired host `device`: that host makes it (`host.bots.command`) and answers its
    /// copy after it, which replaces the one held here. Refused at once while the host is offline.
    pub(super) async fn bots_command_on(&self, device: &str, request: Value) -> R<Value> {
        let (name, online) = self.across().copies.host(device).map_or_else(
            || (device.to_owned(), false),
            |copy| (copy.name.clone(), copy.online),
        );
        if !online {
            return fail(format!(
                "{name} is offline: its bots change only while it is connected."
            ));
        }
        let direct = direct_bot_answer(request["action"].as_str().unwrap_or_default());
        let answer = match self.host.bots_on(device, &request).await {
            // How a host whose Momo predates the action words it (`bots_from`).
            Err(error) if error.message().ends_with(REFUSED_HERE) => {
                return fail(format!(
                    "{name} does not allow this yet. Update Momo on it, then try again."
                ));
            }
            answer => answer?,
        };
        if direct {
            return Ok(answer);
        }
        if request["action"] == "delete"
            && answer.get("deleteChanged").is_none()
            && !answer["state"]["bots"].as_array().is_some_and(|bots| {
                bots.iter()
                    .all(|bot| bot["id"].is_string() && bot["id"] != request["id"])
            })
        {
            return fail(format!("{name} did not confirm that the bot was deleted."));
        }
        let applied = self
            .across()
            .copies
            .apply(device, &name, true, Some(&answer));
        if applied && self.mem().legacy_bot_audience.0 {
            self.host
                .port()
                .tell("botsChanged", &json!({"state":self.bots_state()}));
        }
        Ok(with_command_outcome(self.bots_state(), answer))
    }

    /// `host.bots.list`: this computer's bots and items as its paired devices get them (`{version, state}`). A change
    /// found while reading (a bot edited its soul since) goes to every device first.
    pub fn bots_share(&self) -> Value {
        let own = self.own_bots_state();
        let (change, whole) = {
            let mut across = self.across();
            let change = across.share.take(&own);
            (change, across.share.whole())
        };
        if let Some(change) = change
            && self.mem().legacy_bot_audience.1
        {
            self.host
                .port()
                .tell("botsShared", &json!({ "change": change }));
        }
        whole
    }

    /// A paired device's change to one of this computer's bots (`host.bots.command`): what the owner does on the bot
    /// page, apart from the first access choice of a legacy bot and diagnostics; a change to one of its groups
    /// (`room_from`), a membership check or invitation (`roomCanJoin`, `roomInvite`) and its own group's
    /// question to one of them (`roomAsk`, `roomAskState`, `roomAskStop`). Answers this
    /// computer's copy, or the payload asked for (`direct_bot_answer`). A session handed over (`handTo`) is one of this
    /// computer's.
    pub async fn bots_from(
        &self,
        mut request: Value,
        device: &str,
        device_name: &str,
        create_key: Option<&str>,
    ) -> R<Value> {
        if device.is_empty() {
            return fail("A paired computer must identify itself.");
        }
        let action = request
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        match action.as_str() {
            "roomFollowup" => return self.followup_from(&request, device).await,
            "roomTransferPeer" => return self.receive_transfer(request, device).await,
            "roomBoard" => return self.room_board_from(&request, device).await,
            "itemBoardRows" => return self.item_board_rows(&request, device),
            "roomCanJoin" => return self.room_can_join(&request, device, device_name),
            "roomInvite" => return self.room_invite_from(&request, device, device_name).await,
            "roomRelay" | "roomRelayPost" => return self.relay_from(&request, device),
            "roomMemberPost" => {
                use momo_remote::remote::devices::notices::{BOTS_ROOM_EVENT, notice};
                // Same bounds and authenticated sender as the one-way notice. Only a
                // standalone member post can use this command, never an owner's post.
                let Some((_, mut post)) = notice(BOTS_ROOM_EVENT, &request) else {
                    return fail("Invalid group post.");
                };
                if post.get("mailId").is_some() || post.get("said").is_none() {
                    return fail("Expected a member post outside a question.");
                }
                post["device"] = json!(device);
                self.bots_room_post(&post).await?;
                return Ok(json!({"room":post["room"]}));
            }
            "roomAsk" => return self.room_ask_here(&request, device, device_name).await,
            "roomPicture" => return self.room_picture_here(&request, device).await,
            "roomVisualPost" => return self.room_visual_post(request, device).await,
            "roomFile" => return self.room_file_here(&request, device).await,
            "roomAskState" => return self.room_ask_state(&request, device).await,
            "roomAskStop" => return self.room_ask_stop(&request, device).await,
            BOT_MODEL => return self.group_model_here(&request).await,
            "kickoff" | "packageExport" | "packageImport" => {
                return self.bot_across(&action, &request).await;
            }
            action if is_room_action(action) => {
                return self.room_from(request, device).await;
            }
            _ => {}
        }
        if !FROM_DEVICE.contains(&action.as_str())
            || (matches!(action.as_str(), "create" | "createFolder")
                && !allowed_create_fields(&request, &action))
        {
            return fail(format!("{device_name} cannot {action}{REFUSED_HERE}"));
        }
        if action == "update" {
            // As from this computer's paired page: a legacy bot's first access choice is made in its own window.
            request["pairedWeb"] = json!(true);
        }
        if action == "itemBatch" {
            validate_item_batch(&request)?;
        }
        let receipt = if action == "create" {
            use crate::agentctl::journal::bots::receipt::CreationReceipt;
            let Some(key) =
                create_key.filter(|key| !key.is_empty() && key.len() <= 128 && !device.is_empty())
            else {
                return fail("The host did not identify this bot creation.");
            };
            Some(CreationReceipt {
                device: device.to_owned(),
                key: key.to_owned(),
            })
        } else {
            None
        };
        let mut answer = self.own_bots_command(request, receipt).await?;
        if action == "createFolder" {
            answer["peerCreate"] = json!(true);
        }
        if direct_bot_answer(&action) {
            return Ok(answer);
        }
        Ok(with_command_outcome(self.bots_share(), answer))
    }

    /// What main heard of paired host `device` (`botsRemote`): its whole copy or a change of it (`change`), its link up
    /// or down (`online`), or that it is no longer paired (`forget`). `applied` false: the change is made on a version
    /// not held here, and main reads the whole copy again.
    pub fn bots_remote(&self, update: &Value) -> Value {
        let device = update.get("device").and_then(Value::as_str).unwrap_or("");
        if device.is_empty() {
            return json!({ "applied": false });
        }
        let name = update.get("name").and_then(Value::as_str).unwrap_or(device);
        let online = update.get("online").and_then(Value::as_bool) == Some(true);
        let (applied, roster_changed) = {
            let mut across = self.across();
            let old = across.copies.host(device);
            let was_missing = old.is_none();
            let renamed = old.is_some_and(|h| h.name != name || h.online != online);
            if update.get("forget").and_then(Value::as_bool) == Some(true) {
                (true, across.copies.forget(device))
            } else {
                let applied = match update.get("feed") {
                    Some(feed) => across.copies.feed(device, name, online, feed),
                    None => across
                        .copies
                        .apply(device, name, online, update.get("change")),
                };
                (
                    applied,
                    applied && (renamed || (was_missing && across.copies.host(device).is_some())),
                )
            }
        };
        if roster_changed {
            self.items_sources_changed();
        }
        if applied && update["feed"]["kind"] != "delta" {
            // A group's member may be on no computer any more, or its host be back.
            self.schedule_rooms_settle();
        }
        if applied {
            self.host.port().tell("groupChatsChanged", &json!({}));
            self.review_questions();
        }
        if applied && self.mem().legacy_bot_audience.0 {
            self.host
                .port()
                .tell("botsChanged", &json!({"state":self.bots_state()}));
        }
        json!({ "applied": applied })
    }

    /// The owner's `BotsRequest` on this computer's own bots: the state after it.
    async fn own_bots_command(
        &self,
        request: Value,
        receipt: Option<crate::agentctl::journal::bots::receipt::CreationReceipt>,
    ) -> R<Value> {
        let text = |key: &str| request.get(key).and_then(Value::as_str).map(str::to_owned);
        let id = text("id").unwrap_or_default();
        match request.get("action").and_then(Value::as_str).unwrap_or("") {
            "homeChat" if request["session"].is_string() => {
                return self.saved_native_bot_chat(&id, request["session"].as_str().unwrap());
            }
            "homeChat" => {
                let home = self.open_home_chat(&id).await?;
                // Only the owner's open should join a repaired tab. Reading a saved tail
                // or asking for a bot's path must never wake it. The Home gate is free here.
                let bot = self.bot_by_id(&id)?;
                if let Some(path) = home["path"].as_str()
                    && !bot.paused
                    && bot.home.as_deref() == Some(path)
                    && let Some(handle) = self.chat_handle(&bot, path)
                    && matches!(self.needs_selection(&bot, &handle), Ok(true))
                {
                    // With no eligible account the exact saved Home is still readable.
                    let _ = self.bot_tab(&id).await;
                    let current = self.bot_by_id(&id)?;
                    if let Some(now) = current.home.as_deref()
                        && now != path
                        && current.model_chat(path).as_deref() == Some(now)
                    {
                        return self.saved_native_bot_chat(&id, now);
                    }
                }
                return Ok(home);
            }
            "stopWorker" => {
                let bot = self.bot_named(&id)?;
                let Some(session) = request
                    .get("session")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return fail("Name the worker session to stop.");
                };
                let state = self.host.state();
                let Some(worker) = named_worker(&bot.workers, &state.tabs, session) else {
                    return fail("That worker does not belong to this bot.");
                };
                if let Some(tab) = worker_tab(worker, &state.tabs).filter(|tab| tab.busy) {
                    let assignment = self.worker_assignment(&id, tab);
                    let response = self
                        .host
                        .command(
                            &tab.tab_id,
                            &json!({ "type": "abort", "origin": {"surface":"bot-worker-stop"} }),
                            Deadline::Ms(self.tuning.state_timeout_ms),
                        )
                        .await?;
                    if !response.success {
                        return fail(
                            response
                                .error
                                .as_deref()
                                .unwrap_or("Could not stop the worker."),
                        );
                    }
                    if let Some((item, generation)) = assignment {
                        self.owner_item_for(
                            &json!({"id":item,"wait":super::items::PAUSED_WORKER}),
                            false,
                            Some(generation),
                        )
                        .await?;
                    }
                }
            }
            "get" => {
                if self.sweep_once().await {
                    self.finish_moves().await;
                }
            }
            "artifacts" | "artifactRecall" | "artifactPreview" | "artifactShare"
            | "artifactRevoke" => {
                return self.artifacts_command(&request).await;
            }
            "allowLegacyPeers" => {
                let allow = match request.get("allow") {
                    None => true,
                    Some(Value::Bool(allow)) => *allow,
                    Some(_) => return fail("Select Allow paired computers or Only me."),
                };
                let ids = request
                    .get("ids")
                    .and_then(Value::as_array)
                    .and_then(|ids| {
                        ids.iter()
                            .map(Value::as_str)
                            .collect::<Option<HashSet<_>>>()
                    });
                let Some(ids) = ids else {
                    return fail("Select existing bots whose paired access has not been set.");
                };
                let changed = self
                    .bots()
                    .decide_legacy_peers(&ids, allow)
                    .map_err(super::super::fail::Fail::other)?;
                if !changed {
                    return fail("Select existing bots whose paired access has not been set.");
                }
                self.bots_changed();
            }
            "createFolder" => {
                let Some(name) = request["name"].as_str() else {
                    return fail("A folder preview needs a bot name.");
                };
                let name = name.trim();
                if name.chars().count() > NAME_MAX {
                    return fail(format!("A bot's name is 1 to {NAME_MAX} characters."));
                }
                return Ok(json!({ "folder": self.default_bot_folder(&self.bots(), name)? }));
            }
            "create" => {
                let kickoff = text("kickoff").filter(|kickoff| !kickoff.trim().is_empty());
                if kickoff
                    .as_ref()
                    .is_some_and(|kickoff| kickoff.chars().count() > KICKOFF_MAX)
                {
                    return fail(format!(
                        "A bot's first message is {KICKOFF_MAX} characters at most."
                    ));
                }
                let model = match request.get("model") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(model)) if !model.trim().is_empty() => {
                        crate::agent::concrete_model(model).map(str::to_owned)
                    }
                    _ => return fail("Select a model or use the host's default."),
                };
                use crate::agentctl::journal::bots::peer::{Kickoff, PeerCreate, Routine};
                if receipt.is_none() && request.get("routines").is_some() {
                    return fail("Only a paired bot creation accepts template routines.");
                }
                let routines = Routine::parse(request.get("routines"))
                    .map_err(|why| super::super::fail::Fail::Tool(why.to_owned()))?;
                let folder = request["folder"]
                    .as_str()
                    .map(str::trim)
                    .filter(|f| !f.is_empty());
                let mut bots = self.bots();
                if receipt.is_some() && bots.all().iter().any(|bot| bot.creation_receipt == receipt)
                {
                    return Ok(Value::Null);
                }
                let avatar = Avatar::parse(&request)
                    .map_err(Fail::Tool)?
                    .for_create(bots.all(), request["avatarAuto"] == true);
                let mut bot =
                    self.prepare_bot(&bots, request["name"].as_str().unwrap_or(""), folder)?;
                avatar.apply(&mut bot);
                if let Some(receipt) = &receipt {
                    bot.peer_create = Some(PeerCreate {
                        session_id: None,
                        mail: kickoff.as_ref().map(|_| Kickoff {
                            id: format!(
                                "peer-kickoff-{}",
                                crate::agentctl::journal::attachments::sha256_hex(
                                    receipt.key.as_bytes()
                                )
                            ),
                            journaled: false,
                            limited: false,
                        }),
                        routines,
                    });
                    // A peer's kickoff is not a host-authorized turn.
                    bot.first_run = false;
                }
                bot.creation_receipt = receipt;
                bot.model = model;
                bot.kickoff = kickoff;
                let skills = request["skills"].as_array().map_or(&[][..], Vec::as_slice);
                if let Err(error) = bot_files::seed(
                    Path::new(&bot.folder),
                    &bot.name,
                    request["purpose"].as_str(),
                    request["soul"].as_str(),
                    skills,
                ) {
                    self.discard_unpublished(&bots, &bot);
                    return Err(error);
                }
                self.publish_bot(&mut bots, &bot)?;
                drop(bots);
                self.items().new_board(&bot.id);
                self.bots_changed();
            }
            // One of the bot's own files, read or written (`BotFileRequest`): its answer, not the state.
            "file" => {
                let _lifecycle = self.bot_moves.read().await;
                let bot = self.bot_by_id(&id)?;
                if bot.moving.is_some() {
                    return fail("The bot folder is moving. Try again after the move.");
                }
                // The owner's own write of MEMORY.md is theirs in the memory journal, never guarded.
                return self.memory_owner_file(&bot, &request);
            }
            "learning" => {
                if request["request"]["op"] == "skillHub" {
                    return self.skill_hub(request["request"]["params"].clone()).await;
                }
                let control = self.clone();
                return tokio::task::spawn_blocking(move || {
                    let _lifecycle = control.bot_moves.blocking_read();
                    let bot = control.bot_named(&id)?;
                    if bot.id != id || bot.moving.is_some() {
                        return fail("Select the current bot.");
                    }
                    control.learning(&bot, request["request"].clone())
                })
                .await
                .map_err(|e| Fail::other(e.to_string()))?;
            }
            // The bot's memory journal: each change to MEMORY.md, who made it and where its words came from.
            "memoryHistory" => {
                let _lifecycle = self.bot_moves.read().await;
                let bot = self.bot_by_id(&id)?;
                return self.memory_history_of(&bot);
            }
            // What its settings say of who and what may reach it: a paired computer's page reads it when shown, and the
            // row that computer keeps carries none of it (`bots_share::peer_bot`).
            "access" => {
                let bot = self.bot_by_id(&id)?;
                return Ok(json!({
                    "undecided": bot.undecided_reach(),
                    "skillProjects": bot.skill_projects,
                    "hostMcp": bot.host_mcp,
                    "chatApproval": bot.chat_approval,
                }));
            }
            // Other apps' bots on this computer an import can bring over: `{sources}`, not the state.
            "importSources" => {
                let sources = momo_base::private_profile::host_home()
                    .filter(|home| home.is_absolute())
                    .map(|home| bot_files::import_sources(&home, &|name| std::env::var(name).ok()))
                    .unwrap_or_default();
                return Ok(json!({ "sources": sources }));
            }
            // The bot as one package file the owner picked (`{file}`, not the state).
            "export" => {
                let _lifecycle = self.bot_moves.read().await;
                let bot = self.bot_named(&id)?;
                let file = text("file").unwrap_or_default();
                let package = bot_package::export(&bot)?;
                bot_package::write(&file, &package)?;
                return Ok(json!({ "file": file }));
            }
            // A new bot from a package file: its name made unique, its parts checked before anything is written.
            "importPackage" => {
                let package = super::bot_across::picked_package(&request)?;
                self.import_package(&package)?;
            }
            "update" => {
                let avatar = Avatar::parse(&request).map_err(Fail::Tool)?;
                let bot = self.bot_by_id(&id)?;
                let owner = request.get("pairedWeb") != Some(&Value::Bool(true));
                if !owner && request.get("reach").is_some() && bot.undecided_reach() {
                    return fail("Set up legacy bot access on the owning computer.");
                }
                if let Some(paused) = request.get("paused").and_then(Value::as_bool)
                    && paused != bot.paused
                {
                    self.set_paused(&bot.id, paused).await?;
                }
                // A combined update names a chat from the pre-move roster. Select it before
                // moving its journal so the new home and the saved handle follow together.
                if let Some(home) = text("home").filter(|home| !home.is_empty()) {
                    self.set_home_chat(&bot.id, &home).await?;
                }
                // A rename: its folder in the bots folder follows (`bot_move.rs`), the rest below reads where it is now.
                let previous_folder = &bot.folder;
                if let Some(name) = request.get("name") {
                    self.rename_bot(&bot, name.as_str().unwrap_or_default())
                        .await?;
                } else if bot.managed_folder != Some(false)
                    && self.bots_root.as_deref() == Path::new(&bot.folder).parent()
                {
                    self.sweep_for_edit(&bot, &bot.name).await;
                    self.follow_name(&bot.id).await?;
                }
                let lifecycle = self.bot_moves.read().await;
                let bot = self.bot_by_id(&id)?;
                if bot.moving.is_some() {
                    return fail("The bot folder is moving. Try again after the move.");
                }
                let reach = request.get("reach").and_then(Value::as_array).map(|list| {
                    list.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect::<Vec<String>>()
                });
                // The owner's alone: an agent's `momo_bot set` never reaches these.
                let approval = match request.get("chatApproval") {
                    None => None,
                    Some(Value::Null) => Some(None),
                    Some(Value::String(mode)) if APPROVAL_MODES.contains(&mode.as_str()) => {
                        Some(Some(mode.clone()))
                    }
                    Some(_) => {
                        return fail(format!(
                            "chatApproval is one of {}, or null.",
                            APPROVAL_MODES.join(", ")
                        ));
                    }
                };
                let skill_projects = match request.get("skillProjects").and_then(Value::as_array) {
                    None => None,
                    Some(list) => {
                        let mut folders: Vec<String> = Vec::new();
                        for folder in list.iter().filter_map(Value::as_str).map(str::trim) {
                            if !Path::new(folder).is_absolute() {
                                return fail("skillProjects are absolute folders.");
                            }
                            let folder =
                                super::bot_move::rebased(folder, previous_folder, &bot.folder);
                            if folder != bot.folder && !folders.contains(&folder) {
                                folders.push(folder);
                            }
                        }
                        if folders.len() > SKILL_PROJECTS_MAX {
                            return fail(format!(
                                "A bot takes the skills of {SKILL_PROJECTS_MAX} projects at most."
                            ));
                        }
                        Some(folders)
                    }
                };
                // Which host MCP servers its chats may use: the owner's alone, like the approval mode.
                let host_mcp = match request.get("hostMcp") {
                    None => None,
                    Some(value) => match host_mcp_of(value) {
                        Ok(allowed) => Some(allowed),
                        Err(error) => return fail(error),
                    },
                };
                let scope_changed = host_mcp
                    .as_ref()
                    .is_some_and(|allowed| *allowed != bot.host_mcp);
                let edited = self.edit_bot(&bot.id, reach, owner, |record| {
                    avatar.apply(record);
                    if let Some(approval) = approval {
                        record.chat_approval = approval;
                    }
                    if let Some(folders) = skill_projects {
                        if owner
                            && record.needs_project == Some(true)
                            && folders.iter().any(|path| {
                                !bot.skill_projects.contains(path)
                                    && crate::routines::sidebar_projects::listed()
                                        .project(path)
                                        .is_some_and(|row| row.folder == *path)
                                    && super::bot_files::real_bot_folder(Path::new(path))
                            })
                        {
                            record.needs_project = None;
                        }
                        record.skill_projects = folders;
                    }
                    if let Some(allowed) = host_mcp {
                        record.host_mcp = allowed;
                    }
                    match request.get("model") {
                        Some(Value::Null) => record.model = None,
                        Some(Value::String(model)) => {
                            record.model = Some(model.trim().to_owned()).filter(|m| !m.is_empty());
                        }
                        _ => {}
                    }
                    if let Some(auto) = request.get("autoApprove").and_then(Value::as_bool) {
                        record.auto_approve = auto;
                    }
                    match request.get("staleDays") {
                        Some(Value::Null) => record.stale_days = None,
                        Some(Value::Number(days)) => {
                            record.stale_days = days.as_f64().filter(|days| *days > 0.0);
                        }
                        _ => {}
                    }
                })?;
                if edited.skill_projects != bot.skill_projects {
                    self.refresh_bot_launch(&edited)?;
                }
                drop(lifecycle);
                // Its live chats follow before the owner hears back: a revoked server is gone from them and refused
                // there from this answer on (`modes/bots.ts`), not from the next pass of the bots tick.
                if scope_changed {
                    self.feed_bots().await;
                }
            }
            "deletePreview" => {
                let bot = self.bot_by_id(&id)?;
                return Ok(self.bot_delete_plan(&bot).await?.preview(&bot.id));
            }
            // The reply names what changed (`deleteChanged`) or the chats the delete closed (`deleted`): what the
            // owner's views drop, and nothing else.
            "delete" => {
                let outcome = self.delete_bot(&id, &request["expected"]).await?;
                return Ok(with_command_outcome(self.bots_state(), outcome));
            }
            "item" | "itemBatch" => {
                let outcome = self.owner_item(&request, false).await?;
                return Ok(with_command_outcome(self.bots_state(), outcome));
            }
            "itemsOpened" => self.items_opened(&id, false)?,
            // The bot's page opened (its one retry, in the background) or the owner's Try again (`asked`).
            "kickoff" => {
                if request.get("asked").and_then(Value::as_bool) == Some(true) {
                    self.kickoff_retry(&id, true).await?;
                } else {
                    let control = self.clone();
                    let id = id.clone();
                    tokio::spawn(async move {
                        if let Err(error) = control.kickoff_retry(&id, false).await {
                            eprintln!("[bots] first-run kickoff retry failed: {}", error.message());
                        }
                    });
                }
            }
            "handTo" => {
                let bot = self.bot_named(&id)?;
                let session = text("session").unwrap_or_default();
                let state = self.host.state();
                let target = state
                    .tabs
                    .iter()
                    .find(|tab| {
                        tab.device.is_none()
                            && (tab.tab_id == session
                                || tab.session_path.as_deref() == Some(session.as_str()))
                    })
                    .cloned();
                let Some(target) = target else {
                    return fail(
                        "That session is not open in a tab: open it, then hand it to the bot.",
                    );
                };
                self.hand_to(&bot, &target, &text("text").unwrap_or_default())
                    .await?;
            }
            // A connector of the bot (its page's Connectors): saved new, or changed in place by `schedule`.
            "connect" => {
                let bot = self.bot_named(&id)?;
                let on = request.get("on").cloned().unwrap_or(Value::Null);
                self.connect(&bot, &on, text("schedule").as_deref()).await?;
            }
            "disconnect" => {
                let bot = self.bot_named(&id)?;
                self.disconnect(&bot, &text("schedule").unwrap_or_default())
                    .await?;
            }
            other => return fail(format!("bots: no action {other}")),
        }
        Ok(self.bots_state())
    }
}

fn tidy_change(change: Value) -> R<super::bot_memory::TidyOp> {
    serde_json::from_value(change).map_err(|error| {
        Fail::Tool(format!(
            "memory_tidy takes changes, each {{op: merge|file|archive, …}}: {error}"
        ))
    })
}

/// `BotContext` (`resources/gui-bridge/modes/bots-contracts.ts`) for the chat `tab_id` of `bot`.
pub(super) fn bot_context(
    bot: &BotRecord,
    items: &Items,
    state: &HostState,
    tab_id: &str,
    now: f64,
) -> Value {
    use crate::agentctl::service::sessions::queue;
    let tabs = &state.tabs;
    let queued = queue::queued_items(&bot.id);
    let brief = |item: &ItemRecord| {
        let mut value =
            json!({ "number": item.number, "title": item.title, "status": item.bot_status() });
        if let Some(question) = &item.question {
            value["question"] = serde_json::to_value(question).unwrap_or(Value::Null);
        }
        let queued = queued.contains(&item.id);
        if item.status == "planned" {
            let plan = queue::planned(items, item, now, queued);
            if let Some(number) = plan.blocked_by {
                value["blockedBy"] = json!(number);
            }
            for (key, present) in [
                ("snoozed", plan.snoozed),
                ("queued", queued),
                ("assigned", plan.assigned),
                ("ready", plan.ready),
            ] {
                if present {
                    value[key] = Value::Bool(true);
                }
            }
        } else if item.stage.is_none()
            && !queued
            && super::items::needs_check(state, item, bot, now)
        {
            value["needsCheck"] = Value::Bool(true);
        }
        value
    };
    let open: Vec<&ItemRecord> = items
        .bot_open(&bot.id)
        .filter(|item| item.status == "planned" || !item.snoozed(now))
        .collect();
    let live: Vec<String> = tabs
        .iter()
        .filter(|tab| {
            tab.tab_id != tab_id
                && tab.device.is_none()
                && crate::agentctl::runtime::same_bot_cwd(&tab.cwd, &bot.folder)
                && tab.busy
        })
        .map(|tab| tab.name().to_owned())
        .filter(|name| !name.is_empty())
        .collect();
    let first_run = tabs
        .iter()
        .find(|tab| tab.tab_id == tab_id)
        .is_some_and(|tab| first_run_home(bot, tab));
    json!({
        "bot": {
            "id": bot.id,
            "name": bot.name,
            "paused": bot.paused,
            "folder": bot.folder,
            "firstRun": first_run,
            "home": bot.home,
        },
        "items": open.iter().map(|item| brief(item)).collect::<Vec<Value>>(),
        "needsYou": open
            .iter()
            .filter(|item| item.status == "needs_you")
            .map(|item| brief(item))
            .collect::<Vec<Value>>(),
        "live": live,
        // The host's worker budget, memory and heavy slots, shared by every bot (`sessions::queue::host_line`).
        "host": queue::host_line(),
        // Null = every host MCP server; a list = only those (`modes/bots.ts` drops and refuses the rest).
        "hostMcp": bot.host_mcp,
    })
}

pub(in crate::agentctl::service) fn worker_seen(
    tab: &ControlTab,
    opener: Option<&str>,
    since: &str,
    origin: Option<WorkerOrigin>,
) -> BotWorker {
    BotWorker {
        session: tab
            .session_path
            .as_ref()
            .filter(|file| !file.is_empty())
            .unwrap_or(&tab.tab_id)
            .clone(),
        device: tab.device.clone(),
        origin,
        group_origin: None,
        opened_by_session: opener.map(str::to_owned),
        title: tab.name().to_owned(),
        cwd: tab.cwd.clone(),
        branch: tab
            .worktree
            .as_ref()
            .map(|worktree| worktree.branch.clone()),
        since: since.to_owned(),
    }
}

/// The link to a paired computer refused a read, by its code alone (`has_code` also reads the message's words).
fn link_refused(error: &Fail) -> bool {
    matches!(error, Fail::Other { code: Some(code), .. } if code == "remote_offline")
}

/// What `workers` says of a computer it could not ask. A computer that is off and one that refuses this one both
/// arrive as `remote_offline`, so the notice claims neither, and it says nothing of the workers left out.
fn unlisted_workers_notice(name: Option<&str>) -> String {
    format!(
        "Partial list. {} could not confirm which sessions agents may see, so no worker there is listed. The reason is not known here. Do not assign, reassign, close or clean up work based on what is missing.",
        name.filter(|name| !name.is_empty())
            .unwrap_or("A paired computer")
    )
}

pub(super) fn worker_tab<'a>(worker: &BotWorker, tabs: &'a [ControlTab]) -> Option<&'a ControlTab> {
    tabs.iter().find(|tab| {
        tab.device == worker.device
            && (tab.session_path.as_deref() == Some(worker.session.as_str())
                || tab.tab_id == worker.session
                || tab.former_ids.iter().any(|id| id == &worker.session))
    })
}

/// The worker a stop names. A tab is one worker's; a path may be a session on two computers, and is then the one on this
/// computer, never a guess between two others (`stopBotWorker` in `bot-workers.ts` names those by their tab).
fn named_worker<'a>(
    workers: &'a [BotWorker],
    tabs: &[ControlTab],
    name: &str,
) -> Option<&'a BotWorker> {
    let newest = || workers.iter().rev();
    if let Some(worker) =
        newest().find(|worker| worker_tab(worker, tabs).is_some_and(|tab| tab.tab_id == name))
    {
        return Some(worker);
    }
    let by_path = || newest().filter(|worker| worker.session == name);
    by_path()
        .find(|worker| worker.device.is_none())
        .or_else(|| {
            let first = by_path().next()?;
            by_path()
                .all(|worker| worker.device == first.device)
                .then_some(first)
        })
}

/// The newest item a worker's session or tab is linked to.
pub(super) struct WorkerItem {
    pub(super) id: String,
    number: u32,
    title: String,
    /// The item's reservation is this session's or tab's: the item is its work.
    held: bool,
    review: bool,
}

/// A bot's linked sessions: for each computer (`None` is this one), the item each session or tab there is linked to.
pub(super) type WorkerItems = HashMap<Option<String>, HashMap<String, WorkerItem>>;

/// For each bot, map each worker's session/tab references to its newest linked item.
pub(super) fn collect_worker_items(
    items: &Items,
    bots: &[BotRecord],
    tabs: &[ControlTab],
) -> HashMap<String, WorkerItems> {
    let mut out = HashMap::new();
    for bot in bots {
        let mut holders = Holders::new();
        for worker in bot
            .workers
            .iter()
            .skip(bot.workers.len().saturating_sub(WORKERS_KEPT))
        {
            let tab = worker_tab(worker, tabs);
            for name in [
                Some(worker.session.as_str()),
                tab.map(|tab| tab.tab_id.as_str()),
                tab.and_then(|tab| tab.session_path.as_deref()),
            ]
            .into_iter()
            .flatten()
            {
                holders
                    .entry(name)
                    .or_default()
                    .insert(worker.device.as_deref());
            }
        }
        if holders.is_empty() {
            continue;
        }
        // A session nobody opened from this bot can be the one a link means.
        for tab in tabs.iter().filter(|tab| !tab.viewing) {
            if let Some(on) = tab
                .session_path
                .as_deref()
                .and_then(|path| holders.get_mut(path))
            {
                on.insert(tab.device.as_deref());
            }
        }
        let links = items.bot_session_items(&bot.id, &holders);
        if !links.is_empty() {
            let links = links.into_iter().map(|(device, named)| {
                let named = named.into_iter().map(|(name, (id, number, title))| {
                    let held = items
                        .get(&id)
                        .and_then(|item| item.work.as_ref())
                        .filter(|work| {
                            work.authorized() && work.device == device && work.names(&name)
                        });
                    let item = WorkerItem {
                        id,
                        number,
                        title,
                        held: held.is_some(),
                        review: held.is_some_and(|work| work.review),
                    };
                    (name, item)
                });
                let named = named.collect();
                (device, named)
            });
            out.insert(bot.id.clone(), links.collect());
        }
    }
    out
}

/// Home and its meter agree about a restored worker even before its first agent_start.
pub(super) fn worker_state(tab: Option<&ControlTab>) -> (&'static str, Option<&'static str>) {
    let startup = tab.and_then(ControlTab::worker_startup);
    let state = match tab {
        Some(tab) if tab.busy || tab.resuming || startup.is_some() => "working",
        Some(_) => "idle",
        None => "closed",
    };
    (state, startup)
}

/// In name priority order. A session and its tab can link the same item, but only one may hold it.
pub(super) fn worker_links<'a>(
    worker: &'a BotWorker,
    tab: Option<&'a ControlTab>,
    item_links: Option<&'a WorkerItems>,
) -> impl Iterator<Item = &'a WorkerItem> + Clone {
    let links = item_links.and_then(|links| links.get(&worker.device));
    [
        Some(worker.session.as_str()),
        tab.and_then(|tab| tab.session_path.as_deref()),
        tab.map(|tab| tab.tab_id.as_str()),
    ]
    .into_iter()
    .flatten()
    .filter_map(move |name| links?.get(name))
}

/// One of a bot's workers as the state carries it (`BotWorker` of `src/shared/bots.ts`): the record, what its tab on
/// this computer does now (`working`, `idle`, or `closed` when no tab holds it), its worktree path, and the newest
/// bot item linked to it (`itemId`, `itemNumber`, `itemTitle`, and `holdsItem` when that item is its work).
pub(super) fn worker_json(
    worker: &BotWorker,
    tabs: &[ControlTab],
    item_links: Option<&WorkerItems>,
) -> Value {
    let tab = worker_tab(worker, tabs);
    let mut value = serde_json::to_value(worker).unwrap_or(Value::Null);
    let (state, startup) = worker_state(tab);
    value["state"] = json!(state);
    if let Some(startup) = startup {
        value["startup"] = json!(startup);
    }
    if let Some(tab) = tab {
        value["tabId"] = json!(tab.tab_id);
        if let Some(reason) = &tab.cut_off {
            value["cutOff"] = json!(reason);
        }
        if value["title"].as_str().is_none_or(str::is_empty) && !tab.name().is_empty() {
            value["title"] = json!(tab.name());
        }
        if let Some(worktree) = &tab.worktree {
            if value["branch"].is_null() && !worktree.branch.is_empty() {
                value["branch"] = json!(worktree.branch);
            }
            if !worktree.path.is_empty() {
                value["worktree"] = json!(worktree.path);
            }
        }
    }
    if value.get("worktree").is_none()
        && value["branch"].as_str().is_some_and(|b| !b.is_empty())
        && !worker.cwd.is_empty()
    {
        value["worktree"] = json!(worker.cwd);
    }
    let mut links = worker_links(worker, tab, item_links);
    if let Some(item) = links.clone().next() {
        value["itemId"] = json!(item.id);
        value["itemNumber"] = json!(item.number);
        value["itemTitle"] = json!(item.title);
        if let Some(held) = links.find(|one| one.id == item.id && one.held) {
            value["holdsItem"] = json!(true);
            if held.review {
                value["reviewer"] = json!(true);
            }
        }
    }
    value
}

fn same_home(path: &str, home: &str) -> bool {
    use super::super::host::windows_session_path;
    path == home
        || windows_session_path(home)
            .is_some_and(|key| windows_session_path(path).as_ref() == Some(&key))
}

fn names_home(handle: &ResumeHandle, path: &str) -> bool {
    path == handle.native_id
        || path.starts_with("momo-journal:")
            && handle
                .journal_id()
                .is_some_and(|id| crate::sessions::journal_ref(handle.backend, &id) == path)
}

/// A native id can exist on another computer, backend or account.
pub(super) fn holds_home(tab: &ControlTab, home: &StoredSession) -> bool {
    if tab.device != home.device {
        return false;
    }
    if let Some(expected) = &home.native_handle {
        if tab.backend.is_some_and(|b| b != expected.backend) {
            return false;
        }
        if let Some(live) = &tab.native_handle {
            return live.backend == expected.backend
                && live.native_id == expected.native_id
                && expected.compatible_with_account(live.account_id());
        }
        return tab
            .session_path
            .as_deref()
            .is_some_and(|path| names_home(expected, path));
    }
    // Older peers returned only a path, which may be the underlying native id.
    tab.native_handle
        .as_ref()
        .is_some_and(|h| names_home(h, &home.path))
        || tab.session_path.as_deref().is_some_and(|path| {
            same_home(path, &home.path)
                || path.starts_with("momo-journal:")
                    && journal_refs(&home.path).iter().any(|j| j == path)
        })
}

#[test]
fn memory_tidy_only_suggests_supported_operations() {
    let Err(Fail::Tool(message)) = tidy_change(json!({"op": "replace"})) else {
        panic!("memory_tidy must reject replace");
    };
    // The parser's diagnostic can quote the rejected operation after the guidance.
    assert!(message.starts_with("memory_tidy takes changes, each {op: merge|file|archive, …}: "));
}

#[test]
fn a_restored_worker_reports_pending_resume_and_a_cut_off_turn() {
    let mut tab: ControlTab = serde_json::from_value(json!({
        "tabId":"after-restart","status":"starting","sessionPath":"thread-1",
        "restored":true,"resuming":true
    }))
    .unwrap();
    let worker = worker_seen(&tab, None, "2026-01-01T00:00:00Z", None);
    let row = |tab: &ControlTab| worker_json(&worker, std::slice::from_ref(tab), None);
    assert_eq!(row(&tab)["state"], "working");
    tab.resuming = false;
    tab.status = TabStatus::Ready;
    tab.cut_off = Some("failed".into());
    assert_eq!(row(&tab)["cutOff"], "failed");
    tab.cut_off = None;
    assert_eq!(row(&tab)["state"], "idle");
    assert!(row(&tab).get("cutOff").is_none());
}
