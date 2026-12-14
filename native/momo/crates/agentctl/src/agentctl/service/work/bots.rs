//! Bots (`momo_bot`, the owner's `BotsRequest`; the owner's decision of 25 Nov 2026, Orca's local-first bot model,
//! control-tools.md › Bots, items and rooms): the registry, pause and resume, delete, a bot's Look around routine,
//! handing a session to a bot, a bot by name (`bot:<name>`) and the context each bot chat's omp is handed.
//!
//! V1 subscribers get `botsChanged {state}` or `botsShared {change}`. A paused bot's chats are in `Host::held`:
//! a report to one is kept in the mail outbox and handed over by the pass its resume runs.

use crate::relock::RelockRw;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::super::AgentControl;
use super::super::fail::{Fail, R, fail};
use super::super::host::{Deadline, Host};
use super::super::resolve::{OpenOptions, journal_refs};
use super::super::types::{
    BotArgs, ControlDevice, ControlTab, LOOK_PROMPT_OPENING, ScheduleDraft, ScheduleFrequency,
    SendArgs, StoredSession, TabStatus,
};
use super::bot_files;
use super::bot_first_run::{ChatFacts, bot_command, first_run_home};
use super::bot_package;
use super::bots_share::Kind;
use super::items::item_store_error;
use super::schedule::is_absolute;
use crate::agent::ResumeHandle;
use crate::agentctl::journal::attachments::sha256_hex;
use crate::agentctl::journal::bots::avatar::Avatar;
use crate::agentctl::journal::bots::{
    BotRecord, BotWorker, Bots, STALE_DAYS, WORKERS_KEPT, WorkerOrigin, host_mcp_of, slug,
    specialty,
};
use crate::agentctl::journal::items::{ItemRecord, Items, STATUSES, parse_iso};
use crate::agentctl::journal::looks::{EVERY_CHOICES, FOCUS_MAX, LookSetting, PER_LOOK, TITLE_MAX};
use crate::agentctl::journal::mail_outbox::{
    MailAnswer, OutboxMail, RedeliverDeps, redeliver_mail,
};
use crate::agentctl::journal::write_text;
use crate::agentctl::rules::mail::{
    Mail, MailDelivery, MailKind, delivery_for, mail_details, mail_text,
};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum BotView {
    Legacy,
    Local,
    Peer,
}

/// The longest bot name.
const NAME_MAX: usize = 80;
/// What a bot chat's omp is given to take its context.
const CONTEXT_MS: u64 = 10_000;
/// What a look is told to look for when its owner named nothing (Orca's `bot-look-around-prompt.ts` `DEFAULT_FOCUS`).
const LOOK_DEFAULT_FOCUS: &str = "Anything waiting on your owner: reviews asked of them, failing checks on their work, questions put to them, follow-ups they promised.";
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
pub(super) const TIDY_PROMPT: &str = "Tidy your memory: read MEMORY.md in your folder (and memory/archive.md or a topic file memory/<topic>.md when a line needs it). Then call momo_bot once with action memory_tidy and every change in changes: merge lines that say the same thing and keep one of them word for word ({\"op\":\"merge\",\"lines\":[...],\"keep\":\"...\"}), file a detail into a topic ({\"op\":\"file\",\"line\":\"...\",\"topic\":\"...\"}) and move a line that no longer matters to the archive ({\"op\":\"archive\",\"line\":\"...\"}), naming each line as MEMORY.md writes it. Your owner's rules and undated lines stay as they are, and no change writes new words. Momo writes every file and lists the changes for your owner. Do not edit memory files yourself; no posts, no edits to projects, no sessions opened. Call it with no changes when nothing needs tidying. End with NO_REPLY.";
/// Notification kinds a bot's chats can be quiet about (`Bot.quiet`).
const QUIET_KINDS: [&str; 3] = ["permission", "done", "failed"];
/// What a paired device may ask of this computer's bots (`bots_from`).
const FROM_DEVICE: [&str; 14] = [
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
];

/// A paired bot command that returns its own payload instead of a new roster.
fn direct_bot_answer(action: &str) -> bool {
    matches!(
        action,
        "file" | "memoryHistory" | "learning" | "deletePreview" | "createFolder" | "homeChat"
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

/// A bot's own routine (`bot_routine`).
#[derive(Clone, Copy)]
enum Routine {
    LookAround,
    Tidy,
}

/// What a look asks of the bot (Orca's `bot-look-around-prompt.ts` `lookAroundPrompt`): it reads, and ends in one
/// `momo_bot suggest` that replaces the Suggestions list.
fn look_prompt(focus: &str) -> String {
    let focus = if focus.trim().is_empty() {
        LOOK_DEFAULT_FOCUS
    } else {
        focus.trim()
    };
    format!(
        "{LOOK_PROMPT_OPENING} and suggest up to {PER_LOOK} next steps for their Suggestions list.\n\n\
This look only reads: read files, run read-only commands (gh pr view|list|checks|diff, gh issue view|list, git log|show|diff|status), momo_sessions, momo_item list. Change nothing: no edits, no commits, no sessions opened, no item or MEMORY.md changes.\n\n\
Look for: {focus}\n\n\
Also look at open sessions (momo_sessions) whose work fits your purpose and the focus above and that no bot has taken over. Suggest taking one over only when you can name a concrete next step and what your owner could stop keeping track of; its ask names the session to hand you.\n\n\
First run momo_bot {{\"action\":\"suggestions\"}}: it lists what is still suggested, what your owner started lately (they act on that kind) and what they dismissed (never suggest those again, in any wording).\n\n\
Then call momo_bot {{\"action\":\"suggest\",\"suggestions\":[{{\"title\":\"…\",\"why\":\"…\",\"ask\":\"…\",\"link\":\"…\"}}]}} once with every next step worth it: title says what to do, under {TITLE_MAX} characters; why is one sentence on why now; ask is the message your owner would send you to do it, written as them; link is the thread, issue or pull request it is about, if any. It replaces the list: name a still-true one again with the same title, and pass an empty list when nothing is worth it. Suggest only things with a concrete next step.\n\n\
End with NO_REPLY; one short line for your owner may come before it."
    )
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

/// `HH:MM`, 00:00 to 23:59.
fn is_time(text: &str) -> bool {
    let Some((hours, minutes)) = text.split_once(':') else {
        return false;
    };
    hours.len() == 2
        && minutes.len() == 2
        && hours.parse::<u8>().is_ok_and(|h| h < 24)
        && minutes.parse::<u8>().is_ok_and(|m| m < 60)
}

/// The outbox pass over the receivers' live tabs on this computer and its paired devices; a paused bot's chat is held.
struct OutboxTabs<'a> {
    host: &'a Host,
}

impl RedeliverDeps for OutboxTabs<'_> {
    fn tab_of(&self, session_path: &str, device: Option<&str>) -> Option<String> {
        let state = self.host.state();
        state
            .tabs
            .iter()
            .find(|tab| {
                tab.session_path.as_deref() == Some(session_path) && tab.device.as_deref() == device
            })
            .map(|tab| tab.tab_id.clone())
    }

    fn held(&self, session_path: &str, device: Option<&str>) -> bool {
        self.host.holds(session_path, device)
    }

    async fn send(&self, tab_id: &str, mail: &OutboxMail) -> Option<MailAnswer> {
        if self.host.start_for_mail(tab_id, mail.delivery) {
            return None;
        }
        self.host.redeliver_mail(tab_id, mail).await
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
        let (items, worker_items) = {
            let items = self.items();
            let worker_items = collect_worker_items(&items, &bots, &state.tabs);
            (items.v1(now), worker_items)
        };
        let rows = Value::Array(
            items
                .iter()
                .map(|item| {
                    let bot = bots.iter().find(|bot| bot.id == item.bot);
                    serde_json::to_value(self.read_item(&state, bot, item, now))
                        .unwrap_or(Value::Null)
                })
                .collect(),
        );
        let mut snapshot = self.bot_metadata(bots, &state, now, BotView::Legacy, &worker_items);
        snapshot["items"] = rows;
        snapshot
    }

    pub(super) fn bot_metadata(
        &self,
        bots: Vec<BotRecord>,
        state: &super::super::host::HostState,
        now: f64,
        view: BotView,
        worker_items: &HashMap<String, HashMap<String, (String, u32, String)>>,
    ) -> Value {
        let looks: Vec<Value> = if view == BotView::Peer {
            Vec::new()
        } else {
            let looks = self.looks();
            bots.iter()
                .filter(|bot| bot.look().on)
                .filter_map(|bot| looks.get(&bot.id).map(|look| (bot, look)))
                .map(|(bot, look)| {
                    json!({
                        "bot": bot.id,
                        "items": look.open(now),
                        "seenAt": look.seen_at,
                        "lastLookedAt": look.last_looked_at,
                    })
                })
                .collect()
        };
        let bots_json: Vec<Value> = bots
            .into_iter()
            .map(|mut bot| {
                // Consume the read snapshot. Never encode the entire worker history only
                // to replace it with the visible tail, or encode private receipts and pins.
                let workers = std::mem::take(&mut bot.workers);
                let pins = std::mem::take(&mut bot.chat_pins);
                let native_home = bot.home_handle.take().is_some();
                let peer_create = bot.peer_create.take();
                bot.creation_receipt = None;
                let mut value = serde_json::to_value(&bot).unwrap_or(Value::Null);
                if let Some(fields) = value.as_object_mut() {
                    fields.insert("itemReceipts".into(), Value::Bool(true));
                    // Path tombstones already compare canonical keys. Only a pin deleted
                    // by saved id needs its aliases added to that set.
                    let pruned_keys: HashSet<String> = pins
                        .iter()
                        .filter(|pin| state.deleted_local_id(&pin.id).is_some())
                        .map(|pin| super::super::host::canonical_local_path_key(&pin.path))
                        .collect();
                    let deleted = |path: &str| {
                        state.deleted_at_path(path, None).is_some()
                            || (!pruned_keys.is_empty()
                                && pruned_keys
                                    .contains(&super::super::host::canonical_local_path_key(path)))
                    };
                    let live_pin = pins
                        .iter()
                        .filter(|pin| bot.home.as_ref() == Some(&pin.path))
                        .chain(&pins)
                        .find(|pin| !deleted(&pin.path));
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
                        let replacement = live_pin
                            .map(|pin| pin.path.as_str())
                            .or_else(|| live_sessions.first().map(|path| path.as_str()));
                        fields.insert("home".into(), json!(replacement));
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
                value["lookSetting"] = serde_json::to_value(bot.look()).unwrap_or(Value::Null);
                if let Some(said) = specialty(Path::new(&bot.folder)) {
                    value["specialty"] = json!(said);
                }
                let item_links = worker_items.get(&bot.id);
                value["workers"] = Value::Array(
                    workers
                        .iter()
                        .skip(workers.len().saturating_sub(WORKERS_KEPT))
                        .map(|worker| worker_json(worker, &state.tabs, item_links))
                        .collect(),
                );
                if view == BotView::Peer {
                    super::bots_share::peer_bot(value)
                } else {
                    value["launch"] = json!(self.bot_launch(&bot, view == BotView::Legacy));
                    value
                }
            })
            .collect();
        let mut metadata = json!({});
        metadata["bots"] = Value::Array(bots_json);
        if view != BotView::Peer {
            metadata["rooms"] =
                serde_json::to_value(self.rooms().all()).unwrap_or_else(|_| json!([]));
            metadata["looks"] = Value::Array(looks);
        }
        metadata
    }

    /// The flags each chat of `bot` starts with (main adds them to every spawn in its folder): the approval mode its
    /// owner picked (`--approval-mode`, stock's runtime override), and a settings overlay naming its own `skills/` and
    /// its skill projects' skill folders (`--config`, `skills.customDirectories`). Shortcut: the overlay stands in for a
    /// global `skills.customDirectories` in the bot's chats; merge the two when someone needs both.
    fn bot_launch(&self, bot: &BotRecord, prepare: bool) -> Vec<String> {
        let mut flags: Vec<String> = Vec::new();
        if let Some(mode) = &bot.chat_approval {
            flags.extend(["--approval-mode".to_owned(), mode.clone()]);
        }
        // The bot's own `skills/` (runtime-neutral; omp itself finds only an older bot's `.omp/skills`).
        let own_skills = crate::paths::bot_skills_dir(Path::new(&bot.folder));
        let own_skills = own_skills.is_dir().then_some(own_skills);
        if (own_skills.is_some() || !bot.skill_projects.is_empty())
            && let Some(dir) = &self.bot_config_dir
        {
            let file = dir.join(format!("{}.yml", bot.id));
            if !prepare {
                flags.extend(["--config".to_owned(), file.to_string_lossy().into_owned()]);
                return flags;
            }
            let folders: Vec<String> = own_skills
                .iter()
                .map(|own| own.to_string_lossy().into_owned())
                .chain(bot.skill_projects.iter().flat_map(|project| {
                    [".momo", ".omp", ".claude", ".agents"].map(|kind| {
                        Path::new(project)
                            .join(kind)
                            .join("skills")
                            .to_string_lossy()
                            .into_owned()
                    })
                }))
                .collect();
            let text = json!({ "skills": { "customDirectories": folders } }).to_string();
            if std::fs::read_to_string(&file).ok().as_deref() != Some(text.as_str()) {
                let written = std::fs::create_dir_all(dir)
                    .map_err(|error| error.to_string())
                    .and_then(|()| write_text(&file, &text, Some(0o600)));
                if let Err(error) = written {
                    eprintln!("[bots] {}: skill projects not saved: {error}", bot.name);
                    return flags;
                }
            }
            flags.extend(["--config".to_owned(), file.to_string_lossy().into_owned()]);
        }
        flags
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
        json!({ "args": self.bot_launch(bot, true), "env": env, "approvalMode": bot.chat_approval })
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
        if tab.device.is_some() {
            return Ok(());
        }
        let Some(path) = tab.session_path.as_deref() else {
            return Ok(());
        };
        match self.paused_bot_of(path) {
            Some(name) => fail(format!("The bot {name} is paused")),
            None => Ok(()),
        }
    }

    /// The name of the paused bot `session_path` is a chat of.
    pub fn paused_bot_of(&self, session_path: &str) -> Option<String> {
        self.bots()
            .of_session(session_path)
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
        let base = slug(name);
        let mut candidate = root.join(&base);
        let mut n = 1;
        loop {
            match candidate.symlink_metadata() {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    if bots.of_folder(&candidate.to_string_lossy()).is_none() {
                        return Ok(candidate);
                    }
                }
                Err(e) => return fail(format!("Could not inspect {}: {e}", candidate.display())),
                Ok(_) => {}
            }
            n += 1;
            candidate = root.join(format!("{base}-{n}"));
        }
    }

    pub fn tell_quiet_folders(&self) {
        let bots = self.bots();
        #[derive(serde::Serialize)]
        struct Folder<'a> {
            folder: &'a str,
            quiet: &'a [String],
        }
        #[derive(serde::Serialize)]
        struct Folders<'a> {
            folders: Vec<Folder<'a>>,
        }
        let folders = bots
            .all()
            .iter()
            .map(|b| Folder {
                folder: &b.folder,
                quiet: &b.quiet,
            })
            .collect();
        self.host
            .port()
            .tell("botQuietFolders", &Folders { folders });
    }

    /// Makes a bot: its folder (`~/.momo/bots/<slug>`, made unique, unless one is named) exists afterwards. Its first run
    /// starts: once its home chat exists, Momo speaks first there (`bot_first_run.rs`).
    pub fn create_bot(
        &self,
        name: &str,
        folder: Option<&str>,
        model: Option<&str>,
    ) -> R<BotRecord> {
        let mut bots = self.bots();
        let mut bot = self.prepare_bot(&bots, name, folder)?;
        Avatar::default()
            .for_create(bots.all(), true)
            .apply(&mut bot);
        bot.model = model
            .and_then(crate::agent::concrete_model)
            .map(str::to_owned);
        bots.add(bot.clone());
        drop(bots);
        self.items().new_board(&bot.id);
        self.tell_quiet_folders();
        self.bots_changed();
        Ok(bot)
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
            all_paired: Some(true),
            stale_days: Some(STALE_DAYS),
            // A new bot looks around (Orca's `LOOK_AROUND_DEFAULTS`); its schedule is saved once it has a home chat.
            look_setting: Some(LookSetting::default()),
            created_at: crate::aimemory::value::iso(self.now().max(0.0) as u64),
            first_run: true,
            ..BotRecord::default()
        })
    }

    /// Pauses or resumes a bot (durable). A resume hands its held mail over at once, each report once.
    pub async fn set_paused(&self, id: &str, paused: bool) -> R<BotRecord> {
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
            redeliver_mail(&outbox, &OutboxTabs { host: &self.host }).await;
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
        let bot = self.bot_named(id)?;
        let plan = self.bot_delete_plan(&bot).await?;
        if bot.id != id || !expected["digest"].is_string() {
            return fail("Open the bot's delete confirmation again.");
        }
        let actual = plan.preview(id);
        if &actual != expected {
            return Ok(json!({ "deleteChanged": actual }));
        }
        self.return_bot_asks(id).await?;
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
            .chain(plan.chats())
            .collect();
        if let Some(source) = self.schedule_source(None) {
            for schedule in source.schedules().await? {
                let wakes_it = schedule
                    .draft
                    .wake_session
                    .as_ref()
                    .is_some_and(|session| chats.contains(session));
                let own = [bot.look_around.as_deref(), bot.tidy.as_deref()]
                    .contains(&Some(schedule.id.as_str()));
                if wakes_it || own {
                    source.remove(&schedule.id).await?;
                }
            }
        }
        if let Some(outbox) = self.host.outbox().cloned() {
            let mut senders: Vec<String> = Vec::new();
            for &chat in &chats {
                for mail in outbox.kept_for(chat) {
                    outbox.settle(&mail.id);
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
        self.host
            .ask::<()>("bots.forgetProject", json!({"folder":bot.folder}))
            .await?;
        // A chat may have appeared in another window while its siblings were closing.
        let remaining = self.bot_delete_plan(&self.bot_named(id)?).await?;
        if !plan.covers(&remaining) {
            return Ok(json!({ "deleteChanged": remaining.preview(id) }));
        }
        self.items().remove_bot(id).map_err(item_store_error)?;
        self.rooms().remove_bot(id);
        self.looks().remove_bot(id);
        if let Some(dir) = &self.bot_config_dir
            && let Err(error) = std::fs::remove_file(dir.join(format!("{id}.yml")))
            && error.kind() != std::io::ErrorKind::NotFound
        {
            return fail(error.to_string());
        }
        self.bots().remove(id).map_err(Fail::Tool)?;
        self.tell_quiet_folders();
        self.bots_changed();
        Ok(json!({ "deleted": deleted }))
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

    /// Hands `mail` to the chat `session_path` on this computer. `wake`: like a routine's wake-up, the session is
    /// reached first (an asleep tab started, one no tab holds opened in the background) and the mail starts a turn,
    /// whatever its kind (`triggerTurn`, as an aside: an idle chat starts its turn, a running one reads it at its next
    /// step; a plain note would only be shown on an idle chat, re-review W2-1); otherwise it goes by its kind to the tab
    /// that holds the session, or is kept until one does.
    pub async fn mail_session(&self, session_path: &str, mut mail: Mail, wake: bool) {
        let delivery = if wake {
            MailDelivery {
                trigger_turn: true,
                aside: true,
            }
        } else {
            delivery_for(mail.kind)
        };
        let holder = |state: &super::super::host::HostState| {
            state
                .tabs
                .iter()
                .find(|tab| {
                    tab.session_path.as_deref() == Some(session_path) && tab.device.is_none()
                })
                .map(|tab| tab.tab_id.clone())
        };
        let tab = if wake {
            match self.host.reach(session_path).await {
                Ok(tab) => tab,
                Err(error) => {
                    eprintln!("[bots] could not reach {session_path}: {}", error.message());
                    None
                }
            }
        } else {
            holder(&self.host.state())
        };
        if let Some(tab) = tab {
            mail.to = tab.clone();
            if let Err(error) = self
                .host
                .mail(&tab, &mail_text(&mail), &mail_details(&mail), delivery)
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
                details: mail_details(&mail),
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
    pub(super) async fn deliver_item_mail(&self, session: &str) {
        let _delivery = self.item_delivery.lock().await;
        if let Err(error) = self.hand_item_mail(session).await {
            eprintln!(
                "[items] mail for {session} still pending: {}",
                error.message()
            );
        }
    }

    async fn hand_item_mail(&self, session: &str) -> R<()> {
        if self.host.holds(session, None) {
            return Ok(());
        }
        // An answer can wake the chat for its older notes, but must not overtake them.
        let mut wake = self
            .items()
            .mail_wakes_session(session)
            .map_err(item_store_error)?;
        for _ in 0..8 {
            let tab = if std::mem::take(&mut wake) {
                self.host.reach(session).await?
            } else {
                OutboxTabs { host: &self.host }.tab_of(session, None)
            };
            let Some(tab) = tab else { break };
            if self.host.holds(session, None) {
                break;
            }
            let Some(mail) = self.items().first_mail(session).map_err(item_store_error)? else {
                break;
            };
            let mut details = mail_details(&mail);
            details["itemSession"] = json!(session);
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
        let service = std::sync::Arc::downgrade(&self.0);
        tokio::spawn(async move {
            if let Some(control) = service.upgrade().map(AgentControl)
                && !control.host.port().is_closed()
            {
                control.bots_tick().await;
            }
        });
    }

    /// One bot pass: chats seen with their files join their bot, and every bot chat's omp is handed its context when it
    /// changed. Passes never overlap; one asked meanwhile runs once more after.
    pub async fn bots_tick(&self) {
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
            self.finish_moves().await;
            self.memory_pass().await;
            self.drain_item_mail().await;
            self.arm_looks().await;
            self.arm_tidies().await;
            self.feed_bots().await;
            let mut mem = self.mem();
            if !mem.bot_tick_again {
                mem.bot_ticking = false;
                break;
            }
            mem.bot_tick_again = false;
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
            // Re-read the host snapshot under the bots lock so a concurrent delete/forget_deleted
            // cannot be overwritten by a stale pre-lock tab snapshot.
            let state = self.host.state();
            for tab in state.tabs.iter().filter(|tab| tab.device.is_none()) {
                if let Some(path) = tab.session_path.as_deref().filter(|path| !path.is_empty())
                    && state.deleted_at_path(path, None).is_none()
                    && !crate::sessions::deleted::has(path, None)
                {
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
            let Some(bot) = bots.iter().find(|bot| bot.folder == tab.cwd) else {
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
            let context = bot_context(bot, &self.items(), &state.tabs, &tab.tab_id, now);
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

    /// `momo_bot`.
    pub async fn bot_tool(
        &self,
        caller: &ControlTab,
        tabs: &[ControlTab],
        args: BotArgs,
    ) -> R<String> {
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
            "create" => {
                let name = args.name.as_deref().unwrap_or("").trim().to_owned();
                if !self.host.state().manage_enabled {
                    let state = self.host.state();
                    let approved = self
                        .host
                        .confirm(
                            &caller.tab_id,
                            &state.text("botTitle", &[]),
                            &state.text(
                                "botMessage",
                                &[
                                    (
                                        "caller",
                                        if caller.title.is_empty() {
                                            "—"
                                        } else {
                                            caller.title.as_str()
                                        },
                                    ),
                                    ("name", &name),
                                ],
                            ),
                        )
                        .await?;
                    if !approved {
                        return Ok(
                            "The user declined the bot. Do not ask again unless they tell you to."
                                .to_owned(),
                        );
                    }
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
                let home = self
                    .open_home_chat(&wanted()?.id, args.action == "new_chat")
                    .await?;
                Ok(home["path"].as_str().unwrap_or_default().to_owned())
            }
            "workers" => {
                let Some(bot) = own() else {
                    return fail("Worker lists belong to a bot's own chat.");
                };
                let mut visible_paths = HashMap::new();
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
                                let stored =
                                    self.host.stored(worker.device.as_deref(), None).await?;
                                entry.insert(
                                    stored
                                        .into_iter()
                                        .filter(|row| !row.hidden)
                                        .map(|row| row.path)
                                        .collect::<HashSet<_>>(),
                                )
                            }
                        };
                        let path = tab
                            .and_then(|tab| tab.session_path.as_deref())
                            .unwrap_or(&worker.session);
                        if !paths.contains(path) {
                            continue;
                        }
                    }
                    let mut row = worker_json(worker, tabs, None);
                    row.as_object_mut().unwrap().remove("openedBySession");
                    rows.push(row);
                }
                Ok(json!(rows).to_string())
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
                    "The bot {}: model {}, auto-approve {}, stale after {}, reach {}.",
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
            "look_around" => {
                let bot = wanted()?;
                let patch = LookPatch {
                    on: args.on,
                    every: args.every.clone(),
                    weekdays_only: args.weekdays_only,
                    focus: args.focus.clone(),
                };
                if patch.on.is_none()
                    && patch.every.is_none()
                    && patch.weekdays_only.is_none()
                    && patch.focus.is_none()
                {
                    return fail("look_around needs on, every, weekdays_only or focus.");
                }
                self.look_around(&bot.id, &patch).await
            }
            // The memory upkeep's changes, applied by the core (`bot_memory.rs`), only from the bot's own chat.
            "memory_tidy" => {
                let Some(bot) = own() else {
                    return fail("Only a bot's own chat can tidy its memory.");
                };
                let changes = args
                    .changes
                    .clone()
                    .unwrap_or_default()
                    .into_iter()
                    .map(serde_json::from_value)
                    .collect::<Result<Vec<super::bot_memory::TidyOp>, _>>()
                    .map_err(|error| {
                        Fail::Tool(format!(
                            "memory_tidy takes changes, each {{op: merge|replace|file|archive, …}}: {error}"
                        ))
                    })?;
                self.memory_tidy(&bot, changes)
            }
            "suggest" => {
                let Some(bot) = own() else {
                    return fail("Only a bot's own chat can suggest next steps.");
                };
                let Some(suggestions) = &args.suggestions else {
                    return fail(
                        "suggest needs suggestions: a list, empty when nothing is worth it.",
                    );
                };
                let now = self.now();
                let listed = self.looks().change(&bot.id, |look| {
                    look.look(suggestions, now, || new_id("sug"))
                });
                let listed = match listed {
                    Ok(listed) => listed,
                    Err(why) => return fail(why),
                };
                self.bots_changed();
                Ok(if listed == 0 {
                    "Nothing listed: your owner's Suggestions list is empty now.".to_owned()
                } else {
                    format!("Listed {listed} suggestion(s) for your owner. End with NO_REPLY.")
                })
            }
            "suggestions" => {
                let bot = wanted()?;
                let now = self.now();
                let history = self
                    .looks()
                    .get(&bot.id)
                    .map(|look| look.history(now))
                    .unwrap_or_default();
                let block = |heading: &str, titles: &[String]| {
                    if titles.is_empty() {
                        format!("{heading} none")
                    } else {
                        format!(
                            "{heading}\n{}",
                            titles
                                .iter()
                                .map(|title| format!("- {title}"))
                                .collect::<Vec<String>>()
                                .join("\n")
                        )
                    }
                };
                let look = bot.look();
                Ok([
                    format!(
                        "Look around of the bot {}: {}{}.",
                        bot.name,
                        if look.on {
                            look_when(&look)
                        } else {
                            "off".to_owned()
                        },
                        if look.focus.is_empty() {
                            String::new()
                        } else {
                            format!("; looks for: {}", look.focus)
                        }
                    ),
                    block(
                        "Still listed (suggest again with the same title only if still true):",
                        &history.open,
                    ),
                    block(
                        "Your owner started these lately, so they act on this kind:",
                        &history.started,
                    ),
                    block(
                        "They dismissed these: never suggest them again, in any wording:",
                        &history.dismissed,
                    ),
                ]
                .join("\n\n"))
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

    /// A change to a bot's Look around (Orca's `patchLookAround`: only the fields named change), saved on the record,
    /// then its schedule (the `every` preset's hours, weekdays or every day, into its home chat) saved again, or
    /// removed when off. While the bot has no home chat the setting waits and `arm_looks` saves the schedule once it has.
    pub async fn look_around(&self, id: &str, patch: &LookPatch) -> R<String> {
        let Some(bot) = self.bots().find(id).cloned() else {
            return fail("That bot is gone.");
        };
        let mut look = bot.look();
        if let Some(on) = patch.on {
            look.on = on;
        }
        if let Some(every) = &patch.every {
            if !EVERY_CHOICES.contains(&every.as_str()) {
                return fail(format!("every is one of {}.", EVERY_CHOICES.join(", ")));
            }
            look.every = every.clone();
        }
        if let Some(weekdays_only) = patch.weekdays_only {
            look.weekdays_only = weekdays_only;
        }
        if let Some(focus) = &patch.focus {
            if focus.trim().chars().count() > FOCUS_MAX {
                return fail(format!("focus is {FOCUS_MAX} characters at most."));
            }
            look.focus = focus.trim().to_owned();
        }
        let look = look.normalized();
        if !look.on {
            // Its schedule goes first; the setting says off only once it went, so a schedule that could not be removed
            // never stays behind a bot that says its Look around is off. No pass arms it meanwhile.
            self.mem().look_unarmed.insert(bot.id.clone());
            let removed = match bot.look_around {
                Some(_) => self
                    .bot_routine(&bot, Routine::LookAround, None)
                    .await
                    .map(drop),
                None => Ok(()),
            }
            .and_then(|()| {
                self.change_bot(&bot.id, |record| record.look_setting = Some(look.clone()))
            });
            self.mem().look_unarmed.remove(&bot.id);
            removed?;
            return Ok(format!(
                "Turned off the Look around of the bot {}.",
                bot.name
            ));
        }
        let mut bot = bot;
        bot.look_setting = Some(look.clone());
        self.mem().look_unarmed.remove(&bot.id);
        let when = look_when(&look);
        if bot.home.is_none() {
            self.change_bot(&bot.id, |record| record.look_setting = Some(look))?;
            return Ok(format!(
                "The bot {} will look around {when} once it has a home chat; what it finds goes to its Suggestions list.",
                bot.name
            ));
        }
        let schedule = self.save_look(&bot).await?;
        Ok(format!(
            "The bot {} looks around {when} (schedule {schedule}); what it finds goes to its Suggestions list.",
            bot.name
        ))
    }

    /// The pinned backend, the home tab's backend, then the account pool. A known backend must support this
    /// read-only routine both when saving it and when waking the session.
    pub fn look_backend(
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
                    .with(crate::agent::HarnessCapability::ReadOnlyLookAround),
                crate::agent::registry::DEFAULT_PREFERENCE_ORDER
                    .iter()
                    .copied(),
            )
            .map_err(|gap| Fail::Other {
                message: format!(
                    "The Look around of the bot {} did not start: {}",
                    bot.name,
                    gap.message()
                ),
                code: Some(crate::agent::CapabilityGap::CODE.into()),
            })?;
        }
        Ok(backend)
    }

    /// Saves the bot's Look around schedule as its setting says; the schedule's id.
    async fn save_look(&self, bot: &BotRecord) -> R<String> {
        let look = bot.look();
        let frequency = ScheduleFrequency::Cron { expr: look.cron() };
        let saved = match self.look_backend(bot, bot.home.as_deref()) {
            Ok(_) => {
                self.bot_routine(
                    bot,
                    Routine::LookAround,
                    Some((frequency, look_prompt(&look.focus))),
                )
                .await
            }
            Err(error) => Err(error),
        };
        match saved {
            Ok(schedule) => {
                self.change_bot(&bot.id, |record| record.look_setting = Some(look))?;
                Ok(schedule.unwrap_or_default())
            }
            Err(error) => {
                self.change_bot(&bot.id, |record| {
                    if record.look_around.is_none() {
                        record.look_setting = Some(LookSetting {
                            on: false,
                            ..record.look()
                        });
                    }
                })?;
                Err(error)
            }
        }
    }

    /// A bot whose Look around is on and that has a home chat but no schedule yet (a new bot's first chat) gets it;
    /// one that could not be saved is not tried again this launch until its setting changes.
    pub async fn arm_looks(&self) {
        // Once a launch: the Look around schedules saved before the core stamped them are stamped now.
        if !self.mem().looks_stamped {
            let bots = self.bots().all().to_vec();
            let stamped = self
                .bots()
                .schedules_file()
                .and_then(|file| crate::schedules::stamp_look_arounds(&file, &bots));
            match stamped {
                Ok(_) => self.mem().looks_stamped = true,
                Err(error) => eprintln!("[bots] Look around schedules not stamped yet: {error}"),
            }
        }
        let waiting: Vec<BotRecord> = self
            .bots()
            .all()
            .iter()
            .filter(|bot| bot.look().on && bot.look_around.is_none() && bot.home.is_some())
            .cloned()
            .collect();
        for bot in waiting {
            if self.mem().look_unarmed.contains(&bot.id) {
                continue;
            }
            if let Err(error) = self.save_look(&bot).await {
                eprintln!("[bots] {}: Look around not saved: {error:?}", bot.name);
                self.mem().look_unarmed.insert(bot.id.clone());
            }
        }
    }

    /// Once a launch, each bot's saved memory upkeep routine asks what this version asks (`TIDY_PROMPT`): one saved by
    /// an older version had the model edit the files itself.
    pub async fn arm_tidies(&self) {
        let waiting: Vec<(String, String)> = {
            let mem = self.mem();
            self.bots()
                .all()
                .iter()
                .filter(|bot| !mem.tidy_synced.contains(&bot.id))
                .filter_map(|bot| Some((bot.id.clone(), bot.tidy.clone()?)))
                .collect()
        };
        if waiting.is_empty() {
            return;
        }
        let Some(source) = self.schedule_source(None) else {
            return;
        };
        let Ok(saved) = source.schedules().await else {
            return;
        };
        for (bot, schedule) in waiting {
            let stale = saved
                .iter()
                .any(|row| row.id == schedule && row.draft.prompt != TIDY_PROMPT);
            let updated = if stale {
                source
                    .update(&schedule, |mut draft| {
                        draft.prompt = TIDY_PROMPT.to_owned();
                        draft
                    })
                    .await
                    .map(|_| ())
            } else {
                Ok(())
            };
            // Only a routine that asks this version's words counts as brought over: a failed update is tried again.
            match updated {
                Ok(()) => {
                    self.mem().tidy_synced.insert(bot);
                }
                Err(error) => eprintln!("[bots] {bot}: memory upkeep not updated: {error:?}"),
            }
        }
    }

    /// Turns a bot's memory upkeep routine on (daily at `time`, default 03:00, into its home chat) or off.
    pub async fn tidy_memory(&self, id: &str, on: bool, time: Option<&str>) -> R<String> {
        let Some(bot) = self.bots().find(id).cloned() else {
            return fail("That bot is gone.");
        };
        if !on {
            self.bot_routine(&bot, Routine::Tidy, None).await?;
            return Ok(format!(
                "Turned off the Memory upkeep of the bot {}.",
                bot.name
            ));
        }
        let time = time.unwrap_or("03:00");
        if !is_time(time) {
            return fail("time is HH:MM, 00:00 to 23:59.");
        }
        let frequency = ScheduleFrequency::Daily {
            time: time.to_owned(),
            days: Vec::new(),
        };
        let schedule = self
            .bot_routine(
                &bot,
                Routine::Tidy,
                Some((frequency, TIDY_PROMPT.to_owned())),
            )
            .await?
            .unwrap_or_default();
        Ok(format!(
            "The bot {} tidies its memory daily at {time} (schedule {schedule}).",
            bot.name
        ))
    }

    /// One of a bot's own routines on (`draft`: when and what to ask) or off (None): one schedule that wakes its home
    /// chat, its id on the record; the one it had goes first. The new schedule's id.
    async fn bot_routine(
        &self,
        bot: &BotRecord,
        routine: Routine,
        draft: Option<(ScheduleFrequency, String)>,
    ) -> R<Option<String>> {
        let Some(source) = self.schedule_source(None) else {
            return fail("Scheduled runs are not available on this computer.");
        };
        let (label, held) = match routine {
            Routine::LookAround => ("Look around", bot.look_around.clone()),
            Routine::Tidy => ("Memory upkeep", bot.tidy.clone()),
        };
        let keep = |record: &mut BotRecord, schedule: Option<String>| match routine {
            Routine::LookAround => record.look_around = schedule,
            Routine::Tidy => record.tidy = schedule,
        };
        // One the owner already deleted in Settings is gone anyway; one that could not be deleted keeps its place on
        // the record, so it stays what it is (a Look around stays read-only) and no second one is made beside it.
        if let Some(old) = held.as_deref()
            && let Err(error) = source.remove(old).await
            && !schedule_gone(&error)
        {
            return fail(format!(
                "The {label} of the bot {} was not changed: its schedule could not be removed ({}).",
                bot.name,
                error.message()
            ));
        }
        let Some((frequency, prompt)) = draft else {
            self.change_bot(&bot.id, |record| keep(record, None))?;
            return Ok(None);
        };
        let Some(home) = bot.home.clone() else {
            self.change_bot(&bot.id, |record| keep(record, None))?;
            return fail(format!(
                "The bot {} has no home chat yet, so nothing can wake it: open a session in {} first.",
                bot.name, bot.folder
            ));
        };
        let row = source
            .save(&ScheduleDraft {
                name: format!("{}: {label}", bot.name),
                prompt,
                cwd: bot.folder.clone(),
                frequency,
                model: bot.model.clone(),
                // A Look around only reads (`service/turn_scope.rs`): it never carries the bot's write approval.
                auto_approve: bot.auto_approve && !matches!(routine, Routine::LookAround),
                enabled: true,
                wake_session: Some(home),
                precheck: None,
                results_to: None,
                thinking: None,
                worktree: None,
                // Never a save's: the host stamps it below.
                routine: None,
            })
            .await;
        let row = match row {
            Ok(row) => row,
            Err(error) => {
                if held.is_some() {
                    self.change_bot(&bot.id, |record| keep(record, None))?;
                }
                return Err(error);
            }
        };
        let bot = self.change_bot(&bot.id, |record| keep(record, Some(row.id.clone())))?;
        // A Look around is stamped as one by the host itself (`crate::schedules::stamp_look_arounds`). Until a stamp
        // lands (one that failed is tried again at the next launch's `arm_looks`), the bot's record names it, and a
        // wake of it runs read-only all the same (`runtime/wake.rs`).
        if matches!(routine, Routine::LookAround)
            && let Err(error) = self.bots().schedules_file().and_then(|file| {
                crate::schedules::stamp_look_arounds(&file, std::slice::from_ref(&bot))
            })
        {
            eprintln!("[bots] {}: Look around not stamped yet: {error}", bot.name);
        }
        Ok(Some(row.id))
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

    /// A paired device's `bot:<name>@<this computer>`: the bot's home chat file, refused unless `device` may reach it.
    pub fn bot_home(
        &self,
        name: &str,
        device: &str,
        device_name: Option<&str>,
        from_bot: bool,
    ) -> R<Value> {
        if device.is_empty() {
            return fail("A paired computer must identify itself.");
        }
        let label = device_name
            .filter(|name| !name.is_empty())
            .unwrap_or(device);
        let mut bots = self.bots();
        let Some((bot, first)) = bots
            .message_target(name, from_bot.then_some(label))
            .map_err(super::super::fail::Fail::other)?
        else {
            return fail(format!(
                "No bot \"{name}\". momo_bot {{\"action\":\"list\"}} lists them."
            ));
        };
        if first {
            let reason = format!(
                "The bot {} has no saved choice for messages from paired computers. Its owner can allow them on the bot's computer.",
                bot.name
            );
            drop(bots);
            self.bots_changed();
            return fail(reason);
        }
        let bot = bot.clone();
        let profile = bots.profile().map(Path::to_owned);
        drop(bots);
        let home = Self::message_home(&bot, Some(device), Some(label))?;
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

    pub(super) fn message_home<'a>(
        bot: &'a BotRecord,
        device: Option<&str>,
        device_name: Option<&str>,
    ) -> R<&'a str> {
        if let Some(device) = device
            && bot.all_paired != Some(true)
            && !bot.reach.iter().any(|known| known == device)
        {
            return fail(format!(
                "This bot does not take messages from {}",
                device_name.unwrap_or(device)
            ));
        }
        if bot.paused {
            return fail(format!("The bot {} is paused", bot.name));
        }
        match bot.home.as_deref() {
            Some(home) => Ok(home),
            None => fail(format!("The bot {} has no home chat yet.", bot.name)),
        }
    }

    /// `bot:<name>` on this computer: the tab holding the bot's home chat, reached (an asleep tab started, a closed one
    /// opened in the background) as a message to a closed session would be.
    pub async fn bot_tab(&self, name: &str) -> R<ControlTab> {
        let bot = self.bot_named(name)?;
        let Some(home) = bot.home.clone() else {
            return fail(format!(
                "The bot {} has no home chat yet: the owner opens one in {} first.",
                bot.name, bot.folder
            ));
        };
        let holder = |state: &super::super::host::HostState| {
            state
                .tabs
                .iter()
                .find(|tab| {
                    tab.session_path.as_deref() == Some(home.as_str()) && tab.device.is_none()
                })
                .cloned()
        };
        if let Some(tab) = holder(&self.host.state())
            && tab.status != TabStatus::Asleep
        {
            return Ok(tab);
        }
        self.host.reach(&home).await?;
        let wait = self.tuning.close_wait_ms.max(5_000);
        match self
            .host
            .wait_for(Some(wait), |state| {
                holder(state).filter(|tab| tab.status != TabStatus::Asleep)
            })
            .await
        {
            Some(tab) => Ok(tab),
            None => fail(format!(
                "The home chat of the bot {} did not open.",
                bot.name
            )),
        }
    }

    /// `bot:<name>` (this computer's bot, else the one paired computer whose bot has that name, as a reply to a bot
    /// that wrote from there names it) or `bot:<name>@<device>` (a paired computer's, which refuses unless this
    /// computer is in that bot's reach): the tab of the bot's home chat, a message to which is the ask.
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
        let target = match tabs.iter().find(|tab| holds_home(tab, &home)) {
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

    /// The owner's `BotsRequest` (Settings, the Bots page): the state after it. A change to a paired host's bot or item
    /// (one its copy holds, `bots_share`) goes to that host, which makes it; nothing of it is written here.
    pub async fn bots_command(&self, mut request: Value) -> R<Value> {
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
        match self.bots_owner(&request) {
            Some(device) => self.bots_command_on(&device, request).await,
            None => self.own_bots_command(request, None).await,
        }
    }

    /// The paired host whose bot (`update`, `delete`, `itemsOpened`, `file`, `stopWorker`) or item (`item`) the request names, when
    /// it is not this computer's.
    fn bots_owner(&self, request: &Value) -> Option<String> {
        let kind = match request.get("action").and_then(Value::as_str)? {
            "update" | "deletePreview" | "delete" | "itemsOpened" | "file" | "memoryHistory"
            | "stopWorker" => Kind::Bots,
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
    async fn bots_command_on(&self, device: &str, request: Value) -> R<Value> {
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
        let answer = self.host.bots_on(device, &request).await?;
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
    /// page, apart from importing, handing over a session (R91) and this computer's groups; and its own group's question
    /// to one of them (`roomAsk`, `roomAskStop`). Answers this computer's copy, a file, the delete preview or the proposed folder.
    pub async fn bots_from(
        &self,
        request: Value,
        device: &str,
        device_name: &str,
        create_key: Option<&str>,
    ) -> R<Value> {
        let action = request
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        match action.as_str() {
            "roomAsk" => return self.room_ask_here(&request, device, device_name).await,
            "roomAskStop" => return self.room_ask_stop(&request).await,
            _ => {}
        }
        if !FROM_DEVICE.contains(&action.as_str())
            || (matches!(action.as_str(), "create" | "createFolder")
                && !allowed_create_fields(&request, &action))
            || (action == "update"
                && ["reach", "chatApproval", "skillProjects", "hostMcp"]
                    .iter()
                    .any(|key| request.get(*key).is_some()))
        {
            return fail(format!(
                "{device_name} cannot {action} the bots of this computer."
            ));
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
            "homeChat" => return self.open_home_chat(&id, request["newChat"] == true).await,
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
                let Some(worker) = bot.workers.iter().rev().find(|worker| {
                    worker.session == session
                        || worker_tab(worker, &state.tabs).is_some_and(|tab| tab.tab_id == session)
                }) else {
                    return fail("That worker does not belong to this bot.");
                };
                if let Some(tab) = worker_tab(worker, &state.tabs).filter(|tab| tab.busy) {
                    let response = self
                        .host
                        .command(
                            &tab.tab_id,
                            &json!({ "type": "abort" }),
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
                }
            }
            "get" => {}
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
                    // A peer's kickoff is not a host-authorized turn or a standing Look around job.
                    bot.first_run = false;
                    if let Some(look) = &mut bot.look_setting {
                        look.on = false;
                    }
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
                    if folder.is_none() {
                        let _ = std::fs::remove_dir(&bot.folder);
                    }
                    return Err(error);
                }
                let board = bot.id.clone();
                if bot.creation_receipt.is_some() {
                    bots.add_peer(bot).map_err(super::super::fail::Fail::Tool)?;
                } else {
                    bots.add(bot);
                }
                drop(bots);
                self.items().new_board(&board);
                self.tell_quiet_folders();
                self.bots_changed();
            }
            // One of the bot's own files, read or written (`BotFileRequest`): its answer, not the state.
            "file" => {
                let bot = self.bot_named(&id)?;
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
                let bot = self.bot_named(&id)?;
                return self.memory_history_of(&bot);
            }
            // Other apps' bots on this computer an import can bring over: `{sources}`, not the state.
            "importSources" => {
                let sources = bot_files::home_folder()
                    .map(|home| bot_files::import_sources(&home, &|name| std::env::var(name).ok()))
                    .unwrap_or_default();
                return Ok(json!({ "sources": sources }));
            }
            // The bot as one package file the owner picked (`{file}`, not the state).
            "export" => {
                let bot = self.bot_named(&id)?;
                let file = text("file").unwrap_or_default();
                let package = bot_package::export(&bot)?;
                bot_package::write(&file, &package)?;
                return Ok(json!({ "file": file }));
            }
            // A new bot from a package file: its name made unique, its parts checked before anything is written.
            "importPackage" => {
                let selected = request["caller"]
                    .as_str()
                    .zip(request["selectionId"].as_str());
                let Some(file) =
                    selected.and_then(|(caller, id)| crate::fs::bot_package_pick::take(caller, id))
                else {
                    return fail("Choose the bot package again.");
                };
                let package = bot_package::read(file)?;
                let base = package.name.trim().to_owned();
                let mut name = base.clone();
                let mut n = 2;
                while self.bots().find(&name).is_some() {
                    name = format!("{base} {n}");
                    n += 1;
                }
                let bot = self.create_bot(&name, None, None)?;
                if let Err(error) = bot_package::seed(Path::new(&bot.folder), &bot.name, &package) {
                    self.bots().remove(&bot.id).map_err(Fail::Tool)?;
                    self.tell_quiet_folders();
                    let _ = std::fs::remove_dir_all(&bot.folder);
                    self.bots_changed();
                    return Err(error);
                }
                self.change_bot(&bot.id, |record| {
                    if let Some(look) = package.look_around.clone() {
                        record.look_setting = Some(look.normalized());
                    }
                    record.quiet = QUIET_KINDS
                        .iter()
                        .filter(|kind| package.quiet.iter().any(|given| given.as_str() == **kind))
                        .map(|kind| (*kind).to_owned())
                        .collect();
                    record.stale_days = package.stale_days.filter(|days| *days > 0.0);
                })?;
                if !package.quiet.is_empty() {
                    self.tell_quiet_folders();
                }
            }
            "update" => {
                let avatar = Avatar::parse(&request).map_err(Fail::Tool)?;
                let bot = self.bot_named(&id)?;
                let owner = request.get("pairedWeb") != Some(&Value::Bool(true));
                if !owner && request.get("reach").is_some() && bot.undecided_reach() {
                    return fail("Set up legacy bot access on the owning computer.");
                }
                if let Some(paused) = request.get("paused").and_then(Value::as_bool)
                    && paused != bot.paused
                {
                    self.set_paused(&bot.id, paused).await?;
                }
                // A rename: its folder in the bots folder follows (`bot_move.rs`), the rest below reads where it is now.
                if let Some(name) = text("name")
                    .map(|name| name.trim().to_owned())
                    .filter(|name| !name.is_empty())
                {
                    self.rename_bot(&bot, &name).await?;
                }
                // The owner's Set as home chat (a chat the bot already lists).
                if let Some(home) = text("home").filter(|home| !home.is_empty()) {
                    self.set_home_chat(&bot.id, &home).await?;
                }
                let bot = self.bot_named(&id)?;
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
                            if folder != bot.folder && !folders.iter().any(|known| known == folder)
                            {
                                folders.push(folder.to_owned());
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
                self.edit_bot(&bot.id, reach, owner, |record| {
                    avatar.apply(record);
                    if let Some(approval) = approval {
                        record.chat_approval = approval;
                    }
                    if let Some(folders) = skill_projects {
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
                    if let Some(quiet) = request.get("quiet").and_then(Value::as_array) {
                        record.quiet = QUIET_KINDS
                            .iter()
                            .filter(|kind| quiet.iter().any(|given| given.as_str() == Some(**kind)))
                            .map(|kind| (*kind).to_owned())
                            .collect();
                    }
                })?;
                if request["quiet"].is_array() {
                    self.tell_quiet_folders();
                }
                // Its live chats follow before the owner hears back: a revoked server is gone from them and refused
                // there from this answer on (`modes/bots.ts`), not from the next pass of the bots tick.
                if scope_changed {
                    self.feed_bots().await;
                }
                if let Some(look) = request.get("lookAround").filter(|look| look.is_object()) {
                    self.look_around(&bot.id, &LookPatch::of(look)).await?;
                }
                if let Some(tidy) = request.get("tidy").filter(|tidy| tidy.is_object()) {
                    let on = tidy.get("on").and_then(Value::as_bool).unwrap_or(false);
                    self.tidy_memory(&bot.id, on, tidy.get("time").and_then(Value::as_str))
                        .await?;
                }
            }
            "deletePreview" => {
                let bot = self.bot_named(&id)?;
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
            // The owner's Start or Dismiss of a suggestion (Start then puts its ask in the bot's message box).
            "suggestion" => {
                let bot = self.bot_named(&id)?;
                let act = match text("act").as_deref() {
                    Some("start") => "started",
                    Some("dismiss") => "dismissed",
                    _ => return fail("suggestion: act is start or dismiss."),
                };
                let suggestion = text("suggestion").unwrap_or_default();
                let now = self.now();
                let resolved = self
                    .looks()
                    .change(&bot.id, |look| look.resolve(&suggestion, act, now));
                if let Err(why) = resolved {
                    return fail(why);
                }
                self.bots_changed();
            }
            // The owner saw the bot's Suggestions: what is listed now is no longer new.
            "looksSeen" => {
                let bot = self.bot_named(&id)?;
                let now = self.now();
                let changed = self.looks().change(&bot.id, |look| {
                    let unseen = look.unseen(now) > 0;
                    if unseen {
                        look.seen_at = now;
                    }
                    unseen
                });
                if changed {
                    self.bots_changed();
                }
            }
            "roomCreate" | "roomUpdate" | "roomDelete" | "roomPost" | "roomStop" => {
                self.owner_room(&request).await?;
            }
            "handTo" => {
                let bot = self.bot_named(&id)?;
                let session = text("session").unwrap_or_default();
                let state = self.host.state();
                let target = state
                    .tabs
                    .iter()
                    .find(|tab| {
                        tab.tab_id == session
                            || (tab.device.is_none()
                                && tab.session_path.as_deref() == Some(session.as_str()))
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

/// `BotContext` (`resources/gui-bridge/modes/bots-contracts.ts`) for the chat `tab_id` of `bot`.
pub(super) fn bot_context(
    bot: &BotRecord,
    items: &Items,
    tabs: &[ControlTab],
    tab_id: &str,
    now: f64,
) -> Value {
    let brief = |item: &ItemRecord| {
        let mut value =
            json!({ "number": item.number, "title": item.title, "status": item.status });
        if let Some(question) = &item.question {
            value["question"] = serde_json::to_value(question).unwrap_or(Value::Null);
        }
        value
    };
    let open: Vec<&ItemRecord> = items
        .bot_open(&bot.id)
        .filter(|item| !item.snoozed(now))
        .collect();
    let live: Vec<String> = tabs
        .iter()
        .filter(|tab| {
            tab.tab_id != tab_id && tab.device.is_none() && tab.cwd == bot.folder && tab.busy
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
        "host": crate::agentctl::service::sessions::queue::host_line(),
        // Null = every host MCP server; a list = only those (`modes/bots.ts` drops and refuses the rest).
        "hostMcp": bot.host_mcp,
    })
}

/// A change to a bot's Look around: only the fields named change (`BotsRequest` `update.lookAround`, `momo_bot
/// look_around`).
#[derive(Clone, Debug, Default)]
pub struct LookPatch {
    pub on: Option<bool>,
    pub every: Option<String>,
    pub weekdays_only: Option<bool>,
    pub focus: Option<String>,
}

impl LookPatch {
    /// The owner's `lookAround` object.
    fn of(value: &Value) -> LookPatch {
        LookPatch {
            on: value.get("on").and_then(Value::as_bool),
            every: value
                .get("every")
                .and_then(Value::as_str)
                .map(str::to_owned),
            weekdays_only: value.get("weekdaysOnly").and_then(Value::as_bool),
            focus: value
                .get("focus")
                .and_then(Value::as_str)
                .map(str::to_owned),
        }
    }
}

/// When a Look around runs, as its answers say it (Orca's `LOOK_AROUND_EVERY_LABELS`).
fn look_when(look: &LookSetting) -> String {
    let hours = match look.every.as_str() {
        "every-2h" => "every 2 hours from 8:00 to 20:00",
        "twice-daily" => "twice a day, at 8:00 and 13:00",
        "mornings" => "each morning at 8:00",
        _ => "every 4 hours from 8:00 to 20:00",
    };
    format!(
        "{hours}, {}",
        if look.weekdays_only {
            "on weekdays"
        } else {
            "every day"
        }
    )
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

pub(super) fn worker_tab<'a>(worker: &BotWorker, tabs: &'a [ControlTab]) -> Option<&'a ControlTab> {
    tabs.iter().find(|tab| {
        tab.device == worker.device
            && (tab.session_path.as_deref() == Some(worker.session.as_str())
                || tab.tab_id == worker.session
                || tab.former_ids.iter().any(|id| id == &worker.session))
    })
}

/// For each bot, map each worker's session/tab references to its newest linked item `(id, number, title)`.
pub(super) fn collect_worker_items(
    items: &Items,
    bots: &[BotRecord],
    tabs: &[ControlTab],
) -> HashMap<String, HashMap<String, (String, u32, String)>> {
    let mut out = HashMap::new();
    for bot in bots {
        let mut sessions: Vec<&str> = Vec::new();
        for worker in bot
            .workers
            .iter()
            .skip(bot.workers.len().saturating_sub(WORKERS_KEPT))
        {
            sessions.push(worker.session.as_str());
            if let Some(tab) = worker_tab(worker, tabs) {
                sessions.push(tab.tab_id.as_str());
                if let Some(path) = tab.session_path.as_deref() {
                    sessions.push(path);
                }
            }
        }
        if !sessions.is_empty() {
            let links = items.bot_session_items(&bot.id, &sessions);
            if !links.is_empty() {
                out.insert(bot.id.clone(), links);
            }
        }
    }
    out
}

/// One of a bot's workers as the state carries it (`BotWorker` of `src/shared/bots.ts`): the record, what its tab on
/// this computer does now (`working`, `idle`, or `closed` when no tab holds it), its worktree path, and the newest
/// bot item linked to it (`itemId`, `itemNumber`, `itemTitle`).
pub(super) fn worker_json(
    worker: &BotWorker,
    tabs: &[ControlTab],
    item_links: Option<&HashMap<String, (String, u32, String)>>,
) -> Value {
    let tab = worker_tab(worker, tabs);
    let mut value = serde_json::to_value(worker).unwrap_or(Value::Null);
    value["state"] = json!(match tab {
        // A restored worker is already continuing before its first agent_start.
        // Calling it idle here invites a second dispatch while it is starting.
        Some(tab) if tab.busy || tab.resuming => "working",
        Some(_) => "idle",
        None => "closed",
    });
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
    if let Some(links) = item_links {
        let linked = links
            .get(&worker.session)
            .or_else(|| {
                tab.and_then(|tab| tab.session_path.as_deref())
                    .and_then(|path| links.get(path))
            })
            .or_else(|| tab.and_then(|tab| links.get(&tab.tab_id)));
        if let Some((item_id, number, title)) = linked {
            value["itemId"] = json!(item_id);
            value["itemNumber"] = json!(number);
            value["itemTitle"] = json!(title);
        }
    }
    value
}

/// A schedule removal that failed only because the schedule is gone already (its owner deleted it in Settings).
fn schedule_gone(error: &Fail) -> bool {
    error.message().contains("Schedule not found")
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
fn holds_home(tab: &ControlTab, home: &StoredSession) -> bool {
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
