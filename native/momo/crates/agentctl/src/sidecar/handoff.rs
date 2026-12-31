//! The per-tab handoff authority of a stock OMP lane (R14): the only code that stages, takes, restores, consumes or
//! drops the prior-conversation handoff (`OpenParams.initial_history`) a lane is opened with after an account or
//! backend switch.
//!
//! # Ownership
//!
//! The handoff is staged, owned by exactly one in-flight request that carries it, or gone. A request takes it only if
//! it is staged; it goes back to staged only when THAT request definitively did not run, and only if no session change
//! committed since it was taken (`epoch`). A committed session change drops it, staged or owned: it belonged to the
//! session the lane opened on. A session change that is in flight (or whose result is being verified) holds it, so no
//! snapshot or prompt of the next session reads it meanwhile.
//!
//! # Outcomes, from authoritative signals only
//!
//! - The agent ran: `success && !data.cancelled && data.agentInvoked != false` ([`ran`]). `agentInvoked: false` is an
//!   input stock handled locally: not a turn.
//! - A lost answer (the process exited, the channel closed): the turn evidence stock emitted after the input was
//!   delivered (`agent_start`, `turn_start`, `message_*`, `agent_end`) decides; without it, the session transcript is
//!   read for the input. Never a default.
//! - A session change commits only when the session actually changed: another target than the current session, or
//!   (for a same-place `open_session`) another identity at the next `get_state`. A same-session reopen is a no-op.
//!
//! # Entry points (every path that delivers input to stock/the guest or changes the session)
//!
//! | Entry | Handling |
//! |---|---|
//! | open (`initial_history`) | [`Handoff::stage`] |
//! | `get_messages` while pending | offline / WSL: answered from [`Handoff::pending`]; native: A then the session ([`merge_snapshot`]) |
//! | correlated `prompt` / `abort_and_prompt` (native) | [`Handoff::take`] → [`Handoff::own`] (`Key::Stock`); answer → [`ran`] |
//! | correlated `prompt` (WSL guest) | take → own (`Key::Guest`); the guest queue settles it (`Msg::GuestSettled`) |
//! | `switch_session` / `new_session` / `fork` / `branch` / `handoff` / `open_session` | take → own; answer → commit, no-op or verify |
//! | raw `sidecar.send` of an input or a session change | refused (not written) while the handoff is held |
//! | `sidecar.restart` with another `resumeSessionPath` or cwd | [`Handoff::commit`] after the stop |
//! | sleep / wake / respawn (generation change) | owners keyed by request, not generation: settled as lost |
//! | native ordering buffer (`Msg::Seq`) | a caller gone by dequeue is never written |
//! | WSL guest queue | a caller gone by dequeue is never sent; outcome follows the guest |
//! | answers after the deadline / from a gone caller | settled and observed like any answer |
//! | queue `steer` / `follow_up` | start no run: never touch the handoff |
//! | `agent_control.mail` that wakes the tab (`triggerTurn` / `aside`) | take → own (`Key::Bridge`); a duplicate gives it back |
//! | auto-fallback (main) | reads history through `snapshotHistoryForSwitch` like a direct switch |

use std::collections::BTreeSet;

use serde_json::Value;

use crate::agent::{BackendId, types::HistoryMessage};
use crate::agentctl::journal::items::ItemRecord;
use crate::agentctl::service::{AgentControl, native_lane, types::ControlTab};
use crate::sessions::deleted;

/// Only the objective crosses a runtime replacement. Never transfer a
/// provider session, a cached board, or permission to start another turn.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct Goal {
    source: String,
    stock_id: Option<String>,
    backend: BackendId,
    tab: String,
    bot: Option<String>,
    assignment: Option<(String, u64)>,
    objective: String,
}

/// A live request, never serialized with the transcript or a provider resume handle.
pub(super) struct Recovery {
    lane: String,
    tab: String,
    backend: BackendId,
    session: String,
    stock_id: Option<String>,
    goal: Option<String>,
    inherited: Option<Goal>,
    bot: Option<String>,
    assignment: Option<(String, u64)>,
}

pub(super) struct MemoryRead {
    pub folder: String,
    pub update: Value,
    /// A patch's resulting snapshot, only for backends that must replay it.
    pub after_patch: Option<String>,
}

fn visible(session: &str, backend: Option<BackendId>) -> bool {
    !session.is_empty()
        && !deleted::mutating(session, None)
        && !deleted::has_of(session, None, backend)
}

enum Scope {
    Bot { id: String, folder: String },
    Other(Vec<ItemRecord>),
}

/// Keep the original records intact: rendering marks outdated evidence in a copy.
pub(super) struct PreparedRecovery {
    request: Recovery,
    original: Vec<ItemRecord>,
    text: String,
}

impl PreparedRecovery {
    /// Recheck the live lane, assignment and evidence at the point of delivery.
    pub(super) fn current(self) -> Option<String> {
        (self.request.snapshot()? == self.original).then_some(self.text)
    }
}

impl Recovery {
    pub fn prepare(
        lane: &str,
        backend: BackendId,
        session: String,
        goal: Option<String>,
        bot: Option<String>,
        inherited: Option<&Goal>,
    ) -> Option<Self> {
        let (control, tab) = native_lane(lane, backend, Some(&session))?;
        let assignment = Self::assignment(&control, &tab);
        let bot = bot.or_else(|| control.bots().of_session(&session).map(|b| b.id.clone()));
        if assignment.is_none() && bot.is_none() && goal.is_none() && inherited.is_none() {
            return None;
        }
        Some(Self {
            lane: lane.to_owned(),
            tab: tab.tab_id,
            backend,
            session,
            stock_id: None,
            goal,
            inherited: inherited.cloned(),
            bot,
            assignment,
        })
    }

    pub fn export_goal(&self) -> Option<Goal> {
        if self.goal.is_none() && self.inherited.is_none() {
            return None;
        }
        let rows = self.snapshot()?;
        if let Some(goal) = &self.inherited {
            return Some(goal.clone());
        }
        Some(Goal {
            source: self.session.clone(),
            stock_id: self.stock_id.clone(),
            backend: self.backend,
            tab: self.tab.clone(),
            bot: self
                .bot
                .clone()
                .or_else(|| rows.first().map(|row| row.bot.clone())),
            assignment: self.assignment.clone(),
            objective: super::bot_rules::masked_goal(self.goal.as_deref()?),
        })
    }

    fn assignment(control: &AgentControl, tab: &ControlTab) -> Option<(String, u64)> {
        control
            .items()
            .bound_worker(Some(&tab.tab_id), tab.session_path.as_deref())
            .map(|(id, generation)| (id.to_owned(), generation))
    }

    fn scope(&self, control: &AgentControl, tab: &ControlTab) -> Option<Scope> {
        let state = control.host.state();
        if state.deleted_at_path(&self.session, None).is_some()
            || self
                .stock_id
                .as_ref()
                .is_some_and(|id| state.deleted_local_id(id).is_some())
            || tab.tab_id != self.tab
            || tab.hidden
            || tab.session_moved
            || tab.session_held
            || control.worker_revoked(tab)
        {
            return None;
        }
        if Self::assignment(control, tab) != self.assignment {
            return None;
        }
        if let Some((id, generation)) = &self.assignment {
            if !control.native_worker(tab) || self.bot.is_some() {
                return None;
            }
            let item = control.items().get(id)?.clone();
            let work = item.work.as_ref()?;
            if !work.authorized()
                || work.generation != *generation
                || work.device.is_some()
                || work.session.as_deref() != Some(&self.session)
                || !item.is_open()
                || control
                    .host
                    .state()
                    .deleted_at_path(&item.session, None)
                    .is_some()
                || !visible(&item.session, None)
            {
                return None;
            }
            let bots = control.bots();
            let owner = bots.of_session(&item.session)?;
            return (owner.id == item.bot
                && !owner.paused
                && owner.moving.is_none()
                && !bots
                    .all()
                    .iter()
                    .any(|other| other.id != owner.id && other.has_session(&item.session))
                && !owner.chat_pins.iter().any(|pin| {
                    pin.path == item.session && state.deleted_local_id(&pin.id).is_some()
                }))
            .then(|| Scope::Other(vec![item]));
        }
        {
            let bots = control.bots();
            let Some(owner) = bots.of_session(&self.session) else {
                return (self.bot.is_none()
                    && tab.bot_chat_id.is_none()
                    && bots.of_folder(&tab.cwd).is_none())
                .then(|| Scope::Other(Vec::new()));
            };
            if self.bot.as_ref() != Some(&owner.id)
                || tab.agent_worker
                || bots.all().iter().any(|other| {
                    other.id != owner.id
                        && (other.has_session(&self.session)
                            || other.chat_pins.iter().any(|pin| pin.path == self.session))
                })
                || owner.chat_pins.iter().any(|pin| {
                    pin.path == self.session
                        && (self.stock_id.as_ref() != Some(&pin.id)
                            || state.deleted_local_id(&pin.id).is_some())
                })
                || self.inherited.as_ref().is_some_and(|goal| {
                    goal.source != self.session
                        && owner.superseded_sessions.get(&goal.source) != Some(&self.session)
                })
                || owner.paused
                || owner.moving.is_some()
                || !crate::agentctl::runtime::same_bot_cwd(&owner.folder, &tab.cwd)
                || tab.bot_chat_id.as_ref().is_some_and(|id| id != &owner.id)
            {
                return None;
            }
            Some(Scope::Bot {
                id: owner.id.clone(),
                folder: owner.folder.clone(),
            })
        }
    }

    fn validated(&self) -> Option<(AgentControl, Scope)> {
        if !visible(&self.session, Some(self.backend)) {
            return None;
        }
        let (control, tab) = native_lane(&self.lane, self.backend, Some(&self.session))?;
        let scope = self.scope(&control, &tab)?;
        if let Some(goal) = &self.inherited {
            let owner = match &scope {
                Scope::Bot { id, .. } => Some(id),
                Scope::Other(rows) => rows.first().map(|row| &row.bot),
            };
            let state = control.host.state();
            if goal.tab != tab.tab_id
                || goal.bot.as_ref() != owner
                || goal.assignment != self.assignment
                || !visible(&goal.source, Some(goal.backend))
                || state.deleted_at_path(&goal.source, None).is_some()
                || goal
                    .stock_id
                    .as_ref()
                    .is_some_and(|id| state.deleted_local_id(id).is_some())
            {
                return None;
            }
        }
        Some((control, scope))
    }

    fn snapshot(&self) -> Option<Vec<ItemRecord>> {
        let (control, scope) = self.validated()?;
        let board = match scope {
            Scope::Bot { id, .. } => id,
            Scope::Other(rows) => return Some(rows),
        };
        let store = control.items();
        let mut items: Vec<_> = store
            .bot_open(&board)
            .filter(|item| {
                item.session == self.session && item.bot == board && !item.snoozed(control.now())
            })
            .collect();
        items.sort_by_key(|item| (item.status != "working", std::cmp::Reverse(item.number)));
        Some(items.into_iter().take(16).cloned().collect())
    }

    /// Share recovery's live ownership, tombstone and worker checks. A
    /// bridge frame can select neither the folder nor a different bot.
    pub(super) fn memory_folder(&self, bot: &str) -> Option<String> {
        if self.assignment.is_some() || self.bot.as_deref() != Some(bot) {
            return None;
        }
        let (control, Scope::Bot { folder, .. }) = self.validated()? else {
            return None;
        };
        control
            .host
            .state()
            .deleted_local_id(&self.session)
            .is_none()
            .then_some(folder)
    }

    pub(super) fn read_memory(&self, bot: &str, cursor: Option<&Value>) -> Option<MemoryRead> {
        let folder = self.memory_folder(bot)?;
        let memory = AgentControl::read_bot_memory(&folder)
            .ok()?
            .unwrap_or_default();
        if self.memory_folder(bot)? != folder {
            return None;
        }
        let scope = format!(
            "{}\0{}\0{}",
            self.session,
            self.stock_id.as_deref().unwrap_or(""),
            bot
        );
        let (update, after_patch) = AgentControl::memory_update(&folder, &scope, &memory, cursor);
        Some(MemoryRead {
            folder,
            update,
            after_patch,
        })
    }

    pub fn memory(&self, bot: &str, cursor: Option<&Value>) -> Option<Value> {
        self.read_memory(bot, cursor).map(|read| read.update)
    }

    /// Receipt validation can walk worktrees. Prepare before acquiring the
    /// adapter lock, then validate the original snapshot immediately before use.
    pub(super) async fn prepare_note(self) -> Option<PreparedRecovery> {
        let original = self.snapshot()?;
        if original.is_empty() && self.goal.is_none() && self.inherited.is_none() {
            return None;
        }
        tokio::task::spawn_blocking(move || {
            let goal = self
                .goal
                .as_deref()
                .or_else(|| self.inherited.as_ref().map(|g| g.objective.as_str()));
            let text = super::bot_rules::recovery(goal, &mut original.clone());
            (!text.is_empty()).then_some(PreparedRecovery {
                request: self,
                original,
                text,
            })
        })
        .await
        .ok()?
    }

    pub async fn current(self) -> Option<String> {
        self.prepare_note().await?.current()
    }
}

/// The request that carries the handoff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Key {
    /// A native stock command, by its spawn and id.
    Stock { spawn: u64, id: String },
    /// A WSL guest prompt, by main's `seq`.
    Guest(u64),
    /// A bridge method that starts a turn of its own (`modes.guided_goal`), by main's `seq`.
    Bridge(u64),
}

/// What the request that carried the handoff turned out to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    Ran,
    NotRun,
}

/// The identity a session change is verified against (`sessionId`, `sessionFile`).
pub(super) type Identity = (Option<String>, Option<String>);

struct Owner {
    key: Key,
    history: Vec<HistoryMessage>,
    epoch: u64,
    /// The message the input carried (to find in a transcript after a lost answer); none for a session change.
    sent: Option<String>,
    /// Stock or the guest reported turn activity after the input was delivered.
    evidence: bool,
}

/// A successful same-place `open_session` waits for the next identity to know whether the session changed.
struct Verify {
    before: Identity,
    owner: Option<Owner>,
}

#[derive(Default)]
pub(super) struct Handoff {
    staged: Vec<HistoryMessage>,
    pub goal: Option<Goal>,
    pub active_goal: Option<String>,
    /// The session's slash command catalog, as omp last listed it ([`carries`]).
    commands: Option<BTreeSet<String>>,
    owner: Option<Owner>,
    verify: Option<Verify>,
    epoch: u64,
}

/// Whether an answer says the agent ran the input (or the session change happened).
pub(super) fn ran(answer: &Value) -> bool {
    answer["success"] == true
        && answer["data"]["cancelled"] != true
        && answer["data"]["agentInvoked"] != false
}

/// Whether an input carries the handoff: a slash command goes as typed, and the handoff waits for the next input. Stock
/// names the command by the text up to the first whitespace or colon (`parseSlashCommand`) and runs it only when that
/// name is one of its commands (built-ins, `/skill:*`, extension commands, prompt templates); any other text, also one
/// that starts with an absolute path (`/tmp is my folder`, `/Users/me/x`), is plain text to the model and carries it
/// (R16 B6). `commands` is the session's own catalog (its `available_commands_update`); before omp has told it, a name
/// without a `/` is taken for a command, as stock may run it.
pub(super) fn carries(message: &str, commands: Option<&BTreeSet<String>>) -> bool {
    let Some(body) = message.strip_prefix('/') else {
        return true;
    };
    let name = body
        .split(|c: char| c.is_whitespace() || c == ':')
        .next()
        .unwrap_or("");
    if name.is_empty() || name == "skill" {
        return false;
    }
    if name.contains('/') {
        return true;
    }
    commands.is_some_and(|commands| !commands.contains(name))
}

/// The command names (and aliases) of an `available_commands_update` frame, `None` when it lists none it can read.
pub(super) fn command_names(frame: &Value) -> Option<BTreeSet<String>> {
    let names: BTreeSet<String> = frame["commands"]
        .as_array()?
        .iter()
        .flat_map(|command| {
            let aliases = command["aliases"].as_array().into_iter().flatten();
            std::iter::once(&command["name"]).chain(aliases)
        })
        .filter_map(Value::as_str)
        .filter(|name| !name.is_empty() && name.len() <= 128)
        .map(str::to_owned)
        .collect();
    Some(names)
}

/// R16 B7: A switch's snapshot (`get_messages`) while the handoff is still pending: the prior conversation first, then
/// what the session already holds (a slash command's turn and its reply ran while A stayed staged). A user message that
/// already carried A (delivered, its answer not in yet) keeps only its own text, so A is not repeated. A failed read
/// answers A alone, as before. `None`: not a response it can read.
pub(super) fn merge_snapshot(pending: &[HistoryMessage], answer: &str) -> Option<String> {
    let mut response: Value = serde_json::from_str(answer).ok()?;
    let own = if response["success"] == true {
        response["data"]["messages"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let preamble = prefix(pending);
    let mut messages: Vec<Value> = pending
        .iter()
        .filter(|m| !m.content.trim().is_empty())
        .map(|m| serde_json::json!({"role": m.role, "content": [{"type": "text", "text": m.content}]}))
        .collect();
    for mut message in own {
        if message["role"] == "user" {
            match &mut message["content"] {
                Value::String(text) => {
                    if let Some(rest) = text.strip_prefix(preamble.as_str()) {
                        *text = rest.to_owned();
                    }
                }
                Value::Array(blocks) => {
                    for block in blocks.iter_mut() {
                        if let Some(rest) = block["text"]
                            .as_str()
                            .and_then(|t| t.strip_prefix(preamble.as_str()))
                        {
                            block["text"] = Value::from(rest.to_owned());
                        }
                    }
                }
                _ => {}
            }
        }
        messages.push(message);
    }
    response["success"] = Value::from(true);
    if let Some(object) = response.as_object_mut() {
        object.remove("error");
    }
    response["data"] = serde_json::json!({ "messages": messages });
    Some(response.to_string())
}

/// The bridge method that starts a turn of its own and takes the handoff as `context` (`modes/goal.ts`).
pub(super) const GUIDED_GOAL: &str = "modes.guided_goal";

/// Another session's mail (`agent-control.ts`): one that wakes the tab takes the handoff as `context` too (R16 B5).
pub(super) const MAIL: &str = "agent_control.mail";

/// Whether a bridge method that carried the handoff delivered it: it answered, and not as a mail it already held
/// (`{duplicate: true}`: nothing was sent, so the handoff waits for the next input).
pub(super) fn bridge_ran(
    answer: &Result<Option<Box<serde_json::value::RawValue>>, crate::server::Fault>,
) -> bool {
    match answer {
        Ok(Some(raw)) => {
            serde_json::from_str::<Value>(raw.get()).map_or(true, |v| v["duplicate"] != true)
        }
        Ok(None) => true,
        Err(_) => false,
    }
}

/// The text a turn started outside stock's `prompt` puts in front of its own message: `prefix + message` is what
/// [`crate::agent::types::format_history_handoff_prompt`] makes of `message`.
pub(super) fn prefix(history: &[HistoryMessage]) -> String {
    crate::agent::types::format_history_handoff_prompt(history, "")
}

/// The turn activity that shows an input reached the agent.
pub(super) fn is_turn_evidence(ty: &str) -> bool {
    matches!(
        ty,
        "agent_start" | "turn_start" | "message_start" | "message_end" | "agent_end"
    )
}

/// Whether a transcript's messages (stock's `{role, content}`) hold the user input `sent`.
pub(super) fn transcript_holds(messages: &[Value], sent: &str) -> bool {
    messages.iter().any(|m| {
        m["role"] == "user"
            && match &m["content"] {
                Value::String(text) => text == sent,
                Value::Array(blocks) => blocks.iter().any(|b| b["text"] == sent),
                _ => false,
            }
    })
}

impl Handoff {
    /// omp listed its commands (`available_commands_update`): later inputs are read against them.
    pub fn observe_commands(&mut self, frame: &Value) {
        if let Some(names) = command_names(frame) {
            self.commands = Some(names);
        }
    }

    /// Whether this input carries the handoff ([`carries`] against the session's catalog).
    pub fn carries(&self, message: &str) -> bool {
        carries(message, self.commands.as_ref())
    }

    pub fn stock_recovery(
        &self,
        lane: &str,
        session: String,
        stock_id: &str,
        bot: Option<String>,
    ) -> Option<Recovery> {
        if self.verify.is_some() || stock_id.is_empty() {
            return None;
        }
        let mut request = Recovery::prepare(
            lane,
            BackendId::Omp,
            session,
            self.active_goal.clone(),
            bot,
            self.goal.as_ref(),
        )?;
        request.stock_id = Some(stock_id.to_owned());
        Some(request)
    }

    pub fn stage(&mut self, history: Vec<HistoryMessage>) {
        self.staged = history;
    }

    pub fn staged(&self) -> &[HistoryMessage] {
        &self.staged
    }

    /// The prior conversation not yet delivered: staged, or held by a request whose outcome is not known yet. A
    /// snapshot for another switch reads it, so a switch made while the first input is in flight keeps it.
    pub fn pending(&self) -> &[HistoryMessage] {
        if !self.staged.is_empty() {
            return &self.staged;
        }
        self.owner
            .as_ref()
            .or_else(|| self.verify.as_ref().and_then(|v| v.owner.as_ref()))
            .map_or(&[], |o| o.history.as_slice())
    }

    /// Staged, owned or under verification: a raw input or session change must not bypass it.
    pub fn held(&self) -> bool {
        !self.staged.is_empty() || self.owner.is_some() || self.verify.is_some()
    }

    /// The staged handoff, for a request about to carry it (then [`Handoff::own`] or [`Handoff::give_back`]).
    pub fn take(&mut self) -> Option<Vec<HistoryMessage>> {
        (!self.staged.is_empty()).then(|| std::mem::take(&mut self.staged))
    }

    /// The request never left: the handoff is staged again at once (before its caller hears the refusal).
    pub fn give_back(&mut self, history: Vec<HistoryMessage>) {
        if self.staged.is_empty() {
            self.staged = history;
        }
    }

    pub fn own(&mut self, key: Key, history: Vec<HistoryMessage>, sent: Option<String>) {
        self.owner = Some(Owner {
            key,
            history,
            epoch: self.epoch,
            sent,
            evidence: false,
        });
    }

    pub fn owns(&self, key: &Key) -> bool {
        self.owner.as_ref().is_some_and(|o| o.key == *key)
    }

    /// The owning input's text, for a transcript check after a lost answer.
    pub fn sent(&self, key: &Key) -> Option<&str> {
        self.owner
            .as_ref()
            .filter(|o| o.key == *key)
            .and_then(|o| o.sent.as_deref())
    }

    /// Turn activity arrived: the input that owns the handoff reached the agent.
    pub fn evidence(&mut self) {
        if let Some(owner) = self.owner.as_mut() {
            owner.evidence = true;
        }
    }

    /// Whether the owner saw turn evidence (a lost answer then counts as run).
    pub fn has_evidence(&self, key: &Key) -> bool {
        self.owner
            .as_ref()
            .is_some_and(|o| o.key == *key && o.evidence)
    }

    /// The request `key` is over.
    pub fn settle(&mut self, key: &Key, outcome: Outcome) {
        if !self.owns(key) {
            return;
        }
        if let Some(owner) = self.owner.take() {
            self.restore_if_unrun(owner, outcome);
        }
    }

    fn restore_if_unrun(&mut self, owner: Owner, outcome: Outcome) {
        if outcome == Outcome::NotRun && owner.epoch == self.epoch && self.staged.is_empty() {
            self.staged = owner.history;
        }
    }

    /// A session change committed: the handoff of the previous session is gone.
    pub fn commit(&mut self) {
        self.epoch += 1;
        self.staged.clear();
        self.goal = None;
        self.active_goal = None;
        self.owner = None;
        self.verify = None;
    }

    /// A same-place session change succeeded: the next identity decides whether it committed.
    pub fn verify(&mut self, key: &Key, before: Identity) {
        let owner = if self.owns(key) {
            self.owner.take()
        } else {
            None
        };
        self.verify = Some(Verify { before, owner });
    }

    /// The session's identity was observed (`get_state`).
    pub fn identity(&mut self, now: &Identity) {
        let Some(verify) = self.verify.take() else {
            return;
        };
        if verify.before != *now {
            self.commit();
        } else if let Some(owner) = verify.owner {
            self.restore_if_unrun(owner, Outcome::NotRun);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn history() -> Vec<HistoryMessage> {
        vec![HistoryMessage {
            attribution: None,
            role: "user".into(),
            content: "A".into(),
        }]
    }

    #[test]
    fn ran_requires_success_no_cancel_and_an_invoked_agent() {
        assert!(ran(&json!({"success": true, "data": {}})));
        assert!(ran(&json!({"success": true})));
        assert!(!ran(&json!({"success": false})));
        assert!(!ran(&json!({"success": true, "data": {"cancelled": true}})));
        assert!(!ran(
            &json!({"success": true, "data": {"agentInvoked": false}})
        ));
    }

    #[test]
    fn a_refusal_after_a_committed_change_never_restores() {
        let mut h = Handoff::default();
        h.stage(history());
        let taken = h.take().unwrap();
        let key = Key::Guest(1);
        h.own(key.clone(), taken, Some("x".into()));
        h.commit();
        h.settle(&key, Outcome::NotRun);
        assert!(h.staged().is_empty());
    }

    #[test]
    fn a_same_identity_after_open_session_restores_its_owner() {
        let mut h = Handoff::default();
        h.stage(history());
        let key = Key::Stock {
            spawn: 1,
            id: "gui-1".into(),
        };
        let taken = h.take().unwrap();
        h.own(key.clone(), taken, None);
        let before = (Some("s".into()), Some("/a.jsonl".into()));
        h.verify(&key, before.clone());
        assert!(h.held() && h.staged().is_empty());
        h.identity(&before);
        assert_eq!(h.staged().len(), 1);
        let taken = h.take().unwrap();
        h.own(key.clone(), taken, None);
        h.verify(&key, before);
        h.identity(&(Some("t".into()), Some("/d.jsonl".into())));
        assert!(!h.held());
    }

    #[test]
    fn a_transcript_holds_text_in_either_content_shape() {
        let rows = [
            json!({"role": "user", "content": "q1"}),
            json!({"role": "user", "content": [{"type": "text", "text": "q2"}]}),
        ];
        assert!(transcript_holds(&rows, "q1") && transcript_holds(&rows, "q2"));
        assert!(!transcript_holds(&rows, "q3"));
    }

    #[test]
    fn an_absolute_path_is_plain_text_and_a_command_name_is_not() {
        // R16 B6: stock names a command by the text up to the first space or colon; no command name has a `/`. With the
        // session's catalog, a `/name` it does not list (`/tmp`) is plain text too.
        let catalog = command_names(&json!({"commands": [
            {"name": "model", "aliases": ["models"], "source": "builtin"},
            {"name": "compact", "source": "builtin"},
            {"name": "plan", "source": "builtin"},
            {"name": "skill:review", "source": "skill"},
            {"name": "tmpl", "source": "custom"},
        ]}))
        .unwrap();
        for catalog in [None, Some(&catalog)] {
            for path in [
                "/Users/example/project is my folder. What codename did I give you?",
                "/home/me/x",
                "/tmp/a:b c",
                "//double",
            ] {
                assert!(carries(path, catalog), "{path}");
            }
            for command in [
                "/skill:review the diff",
                "/skill:missing",
                "/model",
                "/models",
                "/compact focus a/b",
                "/",
                "/plan x/y",
            ] {
                assert!(!carries(command, catalog), "{command}");
            }
            assert!(carries("plain", catalog));
        }
        for single in ["/tmp is my temporary directory.", "/etc", "/var: logs"] {
            assert!(!carries(single, None), "{single} before the catalog");
            assert!(carries(single, Some(&catalog)), "{single}");
        }
        assert!(!carries("/tmpl draft", Some(&catalog)));
    }

    #[test]
    fn a_snapshot_merges_a_with_the_session_and_strips_a_delivered_preamble() {
        let a = history();
        let delivered = format!("{}what now?", prefix(&a));
        let answer = json!({"type": "response", "command": "get_messages", "success": true, "data": {"messages": [
            {"role": "user", "content": "/skill:x"},
            {"role": "assistant", "content": "done"},
            {"role": "user", "content": [{"type": "text", "text": delivered}]},
        ]}});
        let merged: Value =
            serde_json::from_str(&merge_snapshot(&a, &answer.to_string()).unwrap()).unwrap();
        let rows = merged["data"]["messages"].as_array().unwrap();
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0]["content"][0]["text"], "A");
        assert_eq!(rows[1]["content"], "/skill:x");
        assert_eq!(rows[3]["content"][0]["text"], "what now?");
        let failed = json!({"type": "response", "success": false, "error": "busy"});
        let merged: Value =
            serde_json::from_str(&merge_snapshot(&a, &failed.to_string()).unwrap()).unwrap();
        assert_eq!(merged["success"], true);
        assert_eq!(merged["data"]["messages"].as_array().unwrap().len(), 1);
    }
}
