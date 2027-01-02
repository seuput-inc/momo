//! `momo_session_open`: `#openCommands`, `#resolveModel`, `#openMany`, `#openOne`, `#openText`, `#ensureStarted`

use crate::relock::Relock;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::time::Instant;

use super::queue::{Admission, Slot};
use super::{CloseHow, TabClose};
use crate::agent::{CapabilityGap, HarnessCapability, RequiredCapabilities};
use crate::agentctl::journal::items::ItemWork;
use crate::agentctl::journal::send_outbox::{OutboxSend, receiver_key};
use crate::agentctl::service::AgentControl;
use crate::agentctl::service::fail::{Fail, R, fail};
use crate::agentctl::service::host::{BACKEND_CHANGED, Deadline, HostState, windows_session_path};
use crate::agentctl::service::js::one_line;
use crate::agentctl::service::messages::sent_answer;
use crate::agentctl::service::ptc::{self, OpStatus};
use crate::agentctl::service::resolve::{DeviceScope, Wanted, local_device};
use crate::agentctl::service::text::{
    folder_key, label, open_in_text, response_data, start_failure, with_dispatch,
};
use crate::agentctl::service::types::{
    ControlDevice, ControlTab, DeviceState, ItemOpen, ModelInfo, OpenArgs, OpenOne, RpcResponse,
    SpawnRequest, SpawnWorktree, StoredSession, WorktreeArg, WorktreeRemoval,
};
use crate::agentctl::service::util::Flight;
use crate::agentctl::service::work::ReviewTarget;
use crate::agentctl::service::wrap::{agent_task_title, dispatch_mark, wrap_agent_message};

struct OpeningItem<'a> {
    control: &'a AgentControl,
    id: &'a str,
    effect: ItemOpen,
    /// The work this open's fresh reservation replaced (`Some`), put back when main refuses the open before it made
    /// anything; `None` for a resent open of a reservation already there.
    replaced: Option<Option<ItemWork>>,
    pending_local: bool,
}

fn uncertain_delivery(error: &Fail) -> bool {
    error.unanswered()
        || error.has_code("rpc_delivery_unknown")
        || error.has_code("remote_offline")
        || error.has_code("remote_timeout")
}

/// A peer error may carry arbitrary text. Only expose the known failure category to a bot.
fn item_peer_failure(error: &Fail) -> Option<Fail> {
    [
        (
            "unsupported",
            "The paired host does not support managed workers. Update Momo on that computer.",
        ),
        (
            "remote_blocked",
            "The paired host denied permission to start this worker.",
        ),
        (
            "remote_unknown_device",
            "The worker's paired device changed or is no longer paired.",
        ),
        ("remote_offline", "The paired worker host is offline."),
        (
            "remote_timeout",
            "The paired worker host did not answer in time.",
        ),
        ("session_deleted", "The managed worker session was deleted."),
    ]
    .into_iter()
    .find(|(code, _)| error.has_code(code))
    .map(|(code, message)| Fail::Other {
        message: message.into(),
        code: Some(code.into()),
    })
}

impl OpeningItem<'_> {
    // Local main accepts the id before creating the worktree and acquiring the tab.
    // Keep the failed generation as a fence against replaying its request.
    fn release_failed_local(&self) -> R<()> {
        let state = self.control.host.state();
        let mut store = self.control.items();
        if let Some(mut work) = store.get(self.id).and_then(|item| item.work.clone())
            && work.effect_key == self.effect.effect_key
            && work.generation == self.effect.generation
            && work.device.is_none()
            && work.session.is_none()
            && work.process_tag.is_none()
            && !work.released
            && work.accepted_tab.as_ref().is_some_and(|id| {
                !state
                    .tabs
                    .iter()
                    .any(|t| t.tab_id == *id || t.former_ids.contains(id))
            })
        {
            work.revoked = true;
            work.released = true;
            store.commit_work(self.id, work).map_err(Fail::Tool)?;
        }
        Ok(())
    }

    // Once a failed setup's tab has closed, a lost discard reply must
    // leave a bound session revoked but still reserved. A successful or
    // unconfirmed first submission never reaches this teardown.
    fn record_rollback(&self, device: &str, released: bool) -> R<()> {
        let mut store = self.control.items();
        if let Some(mut work) = store.get(self.id).and_then(|i| i.work.clone())
            && work.generation == self.effect.generation
            && work.effect_key == self.effect.effect_key
            && work.device.as_deref() == Some(device)
            && !work.released
            && (released || !work.rollback_pending)
        {
            // An unbound reservation still reports "held" to a different
            // request. Pending rollback itself prevents a late bind.
            work.revoked |= released || work.session.is_some();
            work.rollback_pending = !released;
            work.released = released;
            store.commit_work(self.id, work).map_err(Fail::Tool)?;
            if released {
                self.control.artifacts.relock().observe(self.id, None)?;
            }
        }
        Ok(())
    }

    /// The host is the only authority on whether an accepted launch can be
    /// dropped. Silence or a lost connection leaves the same effect reserved.
    async fn rollback(
        &self,
        device: &str,
        tree: Option<&super::super::types::TabWorktree>,
    ) -> R<Option<WorktreeRemoval>> {
        self.record_rollback(device, false)?;
        let removal = self
            .control
            .discard_paired_item_tree(device, &self.effect.effect_key, tree)
            .await?;
        if removal.is_some() {
            self.record_rollback(device, true)?;
        }
        Ok(removal)
    }
}

impl Drop for OpeningItem<'_> {
    fn drop(&mut self) {
        // A cancelled local spawn can still arrive. undo_work and accept_item_open
        // check the same effect under the store lock, so only one can win.
        if self.pending_local
            && let Some(previous) = self.replaced.take()
            && let Err(error) =
                self.control
                    .items()
                    .undo_work(self.id, &self.effect.effect_key, previous)
        {
            eprintln!("[items] worker reservation not restored: {error}");
        }
        let flight = self.control.mem().item_opens.remove(self.id);
        if let Some(flight) = flight {
            flight.settle(());
            self.control.items_v2_changed(true, true);
        }
    }
}

/// One session of an open, as it came out: its tab and what was set up, or why it did not open.
#[derive(Clone, Debug, Default)]
pub struct OpenResult {
    /// "" when the session did not open.
    pub tab_id: String,
    /// A paired worker can report before the host answers its first command.
    item_linked: bool,
    pub error: Option<String>,
    /// No confirmation of the host effect. A plan must not retry this open.
    pub uncertain: bool,
    pub held: Option<String>,
    /// Past the host's worker budget: what its queue line says (`sessions::queue`); it starts by itself later.
    pub queued: Option<String>,
    pub notes: Vec<String>,
    pub worktree: Option<String>,
    pub started: bool,
    pub setup_pending: bool,
    /// Where it opened: its folder, and the computer when that is a paired one.
    pub where_: Option<String>,
}

impl OpenResult {
    /// A plan permits one open per step. Receipts, notes and error text are never references.
    fn emit(&self, link_failed: bool) {
        if !ptc::active() {
            return;
        }
        let session = (!self.tab_id.is_empty()).then_some(&self.tab_id);
        let queued = self.queued.is_some();
        let status = if link_failed {
            OpStatus::CommittedWithWarning
        } else if self.uncertain {
            OpStatus::Unknown
        } else if self.error.is_some() {
            OpStatus::Failed
        } else if queued {
            OpStatus::Queued
        } else {
            OpStatus::Succeeded
        };
        // A newly assigned worker also has a receipt. Only an existing assignment
        // returns a receipt without having opened a new tab.
        let effect = if queued {
            "queued"
        } else if session.is_some() {
            "opened"
        } else if self.held.is_some() {
            "held"
        } else {
            "failed"
        };
        ptc::emit(
            json!({"session":session, "tabId":session, "status":effect, "queued":queued,
            "sessions":[{"id":session,"queued":queued,"started":self.started}]}),
            status,
        );
    }
}

/// The commands of an open (worker marker, model, first message or goal) to one child, none with a
/// deadline (`#openCommands`).
pub struct OpenCommand<'a> {
    control: &'a AgentControl,
    tab_id: &'a str,
    caller_tab_id: &'a str,
    until: Option<Instant>,
}

static RESERVED: AtomicU64 = AtomicU64::new(0);

struct PendingOpen<'a>(&'a AgentControl, &'a str, String);

impl Drop for PendingOpen<'_> {
    fn drop(&mut self) {
        self.0.opened_delete(self.1, &self.2);
    }
}

impl AgentControl {
    // Both open retries and reconciliation must obtain the host's abort
    // receipt. Only a missing tree or a confirmed removal completes it.
    pub(in crate::agentctl::service) async fn discard_paired_item_tree(
        &self,
        device: &str,
        effect_key: &str,
        tree: Option<&super::super::types::TabWorktree>,
    ) -> R<Option<WorktreeRemoval>> {
        let tab = format!("item-{effect_key}");
        let discard = tree.map_or(Value::Bool(true), |tree| json!(tree.reference()));
        let answer = self
            .host
            .peer::<Value>(
                device,
                "host.item.worktree",
                json!({"itemTab":tab,"discard":discard}),
                Some(300_000),
            )
            .await?;
        if answer == true {
            Ok(Some(WorktreeRemoval::Removed))
        } else {
            Ok(serde_json::from_value(answer).ok())
        }
    }

    pub(in crate::agentctl::service) fn accept_item_open(
        &self,
        caller_id: &str,
        effect: &ItemOpen,
        tab_id: &str,
    ) -> R<bool> {
        let state = self.host.state();
        let caller = state
            .tabs
            .iter()
            .find(|tab| tab.tab_id == caller_id)
            .ok_or_else(|| Fail::Tool("The assigning bot chat is gone.".into()))?;
        let (bot, mut work) = self
            .items()
            .get(&effect.item)
            .filter(|item| item.is_open())
            .and_then(|item| Some((item.bot.clone(), item.work.clone()?)))
            .ok_or_else(|| Fail::Tool("No such managed open.".into()))?;
        if !self.item_assigner(caller, &bot)
            || !work.authorized()
            || Some(&work.requested_by) != caller.session_path.as_ref()
            || work.generation != effect.generation
            || work.effect_key != effect.effect_key
        {
            return fail("The managed open is no longer authorized.");
        }
        let mut store = self.items();
        if store
            .get(&effect.item)
            .is_none_or(|item| !item.is_open() || item.work.as_ref() != Some(&work))
        {
            return fail("The item's reservation changed.");
        }
        // A paired open is one dispatch: its effect key, generation and host fence every result it sends back. The
        // same open accepted again (a retry after a dropped link) is the same dispatch.
        if let Some(device) = work.device.as_deref() {
            if tab_id.strip_prefix("item-") != Some(work.effect_key.as_str())
                || state
                    .device(device)
                    .is_none_or(|host| host.state != DeviceState::Online)
            {
                return fail("The worker device or the reserved tab changed.");
            }
            self.artifacts.relock().begin(
                &work.effect_key,
                &effect.item,
                work.generation,
                device,
                &work.effect_key,
                self.now(),
            )?;
        }
        if work.accepted_tab.is_some() {
            return Ok(false);
        }
        work.accepted_tab = Some(tab_id.to_owned());
        store.commit_work(&effect.item, work).map_err(Fail::Tool)?;
        Ok(true)
    }

    /// The commands of an open to the child `tab_id`. None has a deadline (the owner's rule: no fixed time limit ends
    /// work as an error): a command is waited for as long as the child lives, and only a child that closed, exited or
    /// failed ends it, with the reason its omp gave. A child that answers `sidecar_not_ready` or
    /// `sidecar_not_connected` is briefly not ready: wait for its status to read ready again (an `error` for at most
    /// `open_ready_retry_ms`), then send the command once more.
    pub(in crate::agentctl::service) fn open_commands<'a>(
        &'a self,
        tab_id: &'a str,
        caller_tab_id: &'a str,
    ) -> OpenCommand<'a> {
        OpenCommand {
            control: self,
            tab_id,
            caller_tab_id,
            until: None,
        }
    }

    /// `#resolveModel`: `wanted` is a `provider/id`, a model id, or one of the person's model roles (`task`, `smol`,
    /// ...: stock's `modelRoles` in config.yml, read through the caller's omp at open time), which names what that
    /// role runs on now. Never a model id written down anywhere in Momo (the owner's rule, 4 Nov 2026).
    async fn resolve_model(
        &self,
        send: &mut OpenCommand<'_>,
        wanted: &str,
    ) -> R<(ModelInfo, Option<String>)> {
        let answer = send.send(json!({ "type": "get_available_models" })).await?;
        let data = response_data(&answer, "Reading the model list")?;
        let models: Vec<ModelInfo> = data
            .get("models")
            .and_then(Value::as_array)
            .map(|models| {
                models
                    .iter()
                    .filter_map(|model| serde_json::from_value(model.clone()).ok())
                    .collect()
            })
            .unwrap_or_default();
        let lowered = wanted.to_lowercase();
        let named = |model: &ModelInfo| format!("{}/{}", model.provider, model.id);
        if !wanted.contains('/') {
            let answer = send
                .send(json!({ "type": "get_model_roles", "compact": true }))
                .await?;
            let roles = response_data(&answer, "Reading the model roles")?;
            let role = roles
                .get("roles")
                .and_then(Value::as_array)
                .and_then(|roles| {
                    roles.iter().find(|entry| {
                        entry
                            .get("id")
                            .and_then(Value::as_str)
                            .is_some_and(|id| id.to_lowercase() == lowered)
                    })
                });
            if let Some(role) = role {
                let id = role.get("id").and_then(Value::as_str).unwrap_or("");
                let selector = role
                    .pointer("/effective/model")
                    .and_then(Value::as_str)
                    .or_else(|| role.get("model").and_then(Value::as_str))
                    .filter(|selector| !selector.is_empty());
                let found = selector.and_then(|selector| {
                    models
                        .iter()
                        .find(|model| named(model).to_lowercase() == selector.to_lowercase())
                });
                if let Some(found) = found {
                    let level = role
                        .pointer("/effective/thinkingLevel")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    return Ok((found.clone(), level));
                }
                return fail(match selector {
                    Some(selector) => format!(
                        "The {id} role is set to \"{selector}\", which no available model matches. Fix the role in Settings › Models, or give provider/id."
                    ),
                    None => format!(
                        "The {id} role names no model. Set it in Settings › Models, or give provider/id."
                    ),
                });
            }
        }
        if let Some(exact) = models
            .iter()
            .find(|model| named(model).to_lowercase() == lowered)
        {
            return Ok((exact.clone(), None));
        }
        let by_id: Vec<&ModelInfo> = models
            .iter()
            .filter(|model| model.id.to_lowercase() == lowered)
            .collect();
        if by_id.len() == 1 {
            return Ok((by_id[0].clone(), None));
        }
        let near: Vec<String> = models
            .iter()
            .filter(|model| named(model).to_lowercase().contains(&lowered))
            .take(8)
            .map(named)
            .collect();
        fail(if by_id.len() > 1 {
            format!(
                "Model \"{wanted}\" is offered by several providers: {}. Give provider/id.",
                by_id
                    .iter()
                    .map(|model| named(model))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        } else if near.is_empty() {
            format!("No model \"{wanted}\". Use provider/id as the model picker lists it.")
        } else {
            format!("No model \"{wanted}\". Close matches: {}.", near.join(", "))
        })
    }

    /// Whether `caller` is still bot `id`'s own chat on this computer: the bot still owns the caller's folder, and
    /// the caller's tab is still open there on the session it asked from. Checked under `bot_moves`.
    fn bot_caller_holds(&self, caller: &ControlTab, id: &str) -> bool {
        self.bots()
            .of_folder(&caller.cwd)
            .is_some_and(|bot| bot.id == id)
            && self.host.state().tabs.iter().any(|tab| {
                tab.tab_id == caller.tab_id
                    && tab.device.is_none()
                    && tab.session_path == caller.session_path
                    && tab.cwd == caller.cwd
            })
    }

    /// What `opened` (the caller's set of tabs it opened) gains: a tab, or a reservation for one still starting.
    fn opened_add(&self, caller_tab_id: &str, id: &str) {
        let mut mem = self.mem();
        let set = mem.opened.entry(caller_tab_id.to_owned()).or_default();
        if !set.iter().any(|held| held == id) {
            set.push(id.to_owned());
        }
    }

    fn opened_delete(&self, caller_tab_id: &str, id: &str) {
        if let Some(set) = self.mem().opened.get_mut(caller_tab_id) {
            set.retain(|held| held != id);
        }
    }

    /// `#openMany`: every session of an open, at once; one that fails is a result with an error, never a failure of
    /// the others.
    pub(in crate::agentctl::service) async fn open_many(
        &self,
        caller: &ControlTab,
        tabs: &[ControlTab],
        items: Vec<(&OpenOne, Option<Slot>)>,
        show: Option<&str>,
    ) -> R<Vec<OpenResult>> {
        if items
            .iter()
            .any(|(item, _)| item.mode.as_deref().is_some_and(|mode| mode != "goal"))
        {
            return fail(
                r#"Plan mode was removed from Momo: open the session with mode "goal" (the message becomes its goal) or with no mode (a plain first message)."#,
            );
        }
        if self.stopping(&caller.tab_id) {
            return fail("This session is closing: start nothing new.");
        }
        // Read for what it records (the tabs main kept the opener of), before the reservations are added.
        let _ = self.opened_by(&self.host.state(), &caller.tab_id, tabs);
        // Marked before the first await, so "opened by you" covers sessions still starting.
        let outcomes = crate::agentctl::service::util::join::all(
            items
                .into_iter()
                .map(|(item, slot)| {
                    let key = format!(
                        "pending:{}-{}",
                        RESERVED.fetch_add(1, Ordering::Relaxed),
                        self.now()
                    );
                    self.opened_add(&caller.tab_id, &key);
                    let pending = PendingOpen(self, &caller.tab_id, key);
                    crate::agentctl::service::util::join::boxed(
                        self.open_one(caller, item, pending, slot),
                    )
                })
                .collect(),
        )
        .await;
        let results: Vec<OpenResult> = outcomes
            .into_iter()
            .map(|outcome| match outcome {
                Ok(result) => result,
                Err(error) => OpenResult {
                    uncertain: error.unanswered() || matches!(&error, Fail::Other { code: Some(code), .. } if code == "rpc_delivery_unknown"),
                    error: Some(error.message()),
                    ..OpenResult::default()
                },
            })
            .collect();
        let first = results.iter().find(|result| !result.tab_id.is_empty());
        if let (Some(show), Some(first)) = (show, first)
            && show != "background"
        {
            self.host.view(&caller.tab_id, &first.tab_id, show);
        }
        let state = self.host.state();
        let live = state.tabs(&caller.tab_id);
        Ok(results
            .into_iter()
            .map(|result| {
                let tab = if result.tab_id.is_empty() {
                    None
                } else {
                    live.as_ref()
                        .and_then(|tabs| tabs.iter().find(|entry| entry.tab_id == result.tab_id))
                };
                let where_ = tab.map(|tab| {
                    format!(
                        "{}{}",
                        tab.cwd,
                        tab.device_name
                            .as_deref()
                            .filter(|name| !name.is_empty())
                            .map_or_else(String::new, |name| format!(" on {name}"))
                    )
                });
                OpenResult { where_, ..result }
            })
            .collect())
    }

    /// `args` as the ordinary session it opens when it only follows up on an item: a review or a one-off check of the
    /// work of a worker that finished (#762). It is no second worker, so it reserves nothing and the one that holds the
    /// item keeps it with its branch; it starts in that worker's checkout unless the caller said where, and its opener
    /// links it to the item beside that worker (`link_result`). None: the open asks for the item itself.
    fn follow_up(
        &self,
        caller: &ControlTab,
        bot: Option<&str>,
        args: &OpenOne,
    ) -> R<Option<(OpenOne, ReviewTarget)>> {
        let Some((id, bot)) = args.item.as_deref().zip(bot) else {
            return Ok(None);
        };
        if !follows_up(args) || !self.item_assigner(caller, bot) {
            return Ok(None);
        }
        let work = {
            let store = self.items();
            store
                .get(id)
                .filter(|item| item.bot == bot && item.is_open())
                // A predecessor not done holds every open on the item: the item's own path says which one it is.
                .filter(|item| crate::agentctl::service::work::waits_for(&store, item).is_none())
                .and_then(|item| item.work.clone())
                .filter(ItemWork::authorized)
        };
        let Some(work) = work else {
            return Ok(None);
        };
        let state = self.host.state();
        let Some(session) = work.session.as_deref().filter(|session| {
            state
                .deleted_at_path(session, work.device.as_deref())
                .is_none()
        }) else {
            return Ok(None);
        };
        let holder = holder_tab(&state, &work);
        if !self.work_rests(&state, caller, &work, holder) {
            return Ok(None);
        }
        if let Ok((incoming, resent)) =
            crate::agentctl::service::ITEM_OPEN_REQUEST.try_with(Clone::clone)
        {
            // The worker's own open, sent again, gets the worker's receipt.
            if work
                .request
                .as_ref()
                .is_some_and(|saved| saved.id == incoming.id)
            {
                return Ok(None);
            }
            // Nothing durable says whether the first try opened it: a second reviewer is worse than a look at the list.
            if resent {
                return fail(
                    "This open may already have run. Look for its session with momo_sessions {\"mine\":true} before you open another.",
                );
            }
        }
        let mut open = OpenOne {
            item: None,
            ..args.clone()
        };
        let there = match open.device.as_deref() {
            Some(name) => self.device(name)?.map(|device| device.id) == work.device,
            None => true,
        };
        let placed = match open.worktree {
            None => false,
            // Said with a folder, it means that folder as it is.
            Some(WorktreeArg::Flag(false)) => open.folder.is_some(),
            Some(_) => true,
        };
        if there && !placed {
            if let Some(checkout) = self.work_checkout(caller, &work, session, holder)
                && match open.folder.as_deref() {
                    None => true,
                    // A bot names its project in every open. The branch under review is not checked out there.
                    Some(folder) if work.device.is_none() => {
                        other_checkout(Path::new(folder), Path::new(&checkout))
                    }
                    // That computer's folders cannot be read from here, and the project named may be this one's.
                    Some(folder) => {
                        !spelled_inside(folder, &checkout)
                            && !(open.device.is_some()
                                && holder
                                    .and_then(|tab| tab.worktree.as_ref())
                                    .is_some_and(|tree| !spelled_inside(folder, &tree.base_cwd)))
                    }
                }
            {
                open.folder = Some(checkout);
            }
            open.device = open.device.or_else(|| work.device.clone());
        }
        // Left out, it never means a new branch here: that one would hold nothing to review.
        open.worktree.get_or_insert(WorktreeArg::Flag(false));
        Ok(Some((open, ReviewTarget::new(id, &work, session))))
    }

    /// Whether the worker of an item has done what it was last asked. A `done` it reported before changes were asked
    /// for says nothing about the turn that makes them, so only the running state and the report of the current
    /// dispatch count: a turn that still closes after that report may be followed up, any other running one may not.
    fn work_rests(
        &self,
        state: &HostState,
        caller: &ControlTab,
        work: &ItemWork,
        holder: Option<&ControlTab>,
    ) -> bool {
        let Some(tab) = holder else {
            // Its tab is closed, unless its computer is out of reach and took its tabs out of the list.
            return work.device.as_deref().is_none_or(|id| {
                state
                    .device(id)
                    .is_some_and(|device| device.state == DeviceState::Online)
            });
        };
        // Handed more work it has not received, or whose turn the tab does not show yet (it still shows the turn that
        // ended before): up or not, what it did last is no longer what there is to review.
        let turn = tab.last_run.as_ref().and_then(|run| run.id);
        let owed = self.mailbox.awaiting_receipt(&tab.tab_id)
            || turn.is_some() && self.mem().dispatch_turn.get(&tab.tab_id).copied() == turn;
        if !tab.busy && !tab.setup_pending && !tab.recovering() && !owed {
            return true;
        }
        let opener = state.parent_of(&tab.tab_id).unwrap_or(&caller.tab_id);
        !tab.resuming
            && !tab.setup_pending
            && self.mailbox.dispatch_finished(&tab.tab_id, opener)
            // Somebody may have written to it since, in its own tab: that turn is no part of the report.
            && (!tab.busy
                || tab.busy_since.is_some()
                    && self
                        .mailbox
                        .state(&tab.tab_id, opener)
                        .is_some_and(|mail| mail.busy_since == tab.busy_since))
    }

    /// The folder an item's work is in, on `work.device`, while it is known to be there.
    fn work_checkout(
        &self,
        caller: &ControlTab,
        work: &ItemWork,
        session: &str,
        holder: Option<&ControlTab>,
    ) -> Option<String> {
        if let Some(tab) = holder {
            return Some(
                tab.worktree
                    .as_ref()
                    .map_or_else(|| tab.cwd.clone(), |tree| tree.path.clone()),
            );
        }
        let bots = self.bots();
        let workers = &bots.of_folder(&caller.cwd)?.workers;
        let worker = workers.iter().rev().find(|worker| {
            worker.device == work.device
                && (worker.session == session
                    || work.accepted_tab.as_ref() == Some(&worker.session))
        })?;
        // Its checkout may have gone with its tab. Only the other computer can say so of one there, when it opens it.
        (worker.device.is_some() || Path::new(&worker.cwd).is_dir()).then(|| worker.cwd.clone())
    }

    /// An item that closed while a session was opening to look at its work leaves that session nothing to do.
    fn still_open(&self, review: Option<&ReviewTarget>) -> R<()> {
        if review.is_none_or(|target| {
            self.items()
                .get(&target.item)
                .is_some_and(|item| target.current(item).is_some())
        }) {
            return Ok(());
        }
        fail(
            "The item closed or changed assignment while this session was opening. The session ended before its first message.",
        )
    }

    /// Links the session an open made to the item it names. One that closed meanwhile does not take it: the session
    /// works already, so its opener keeps the address and hears why the item does not list it.
    pub(in crate::agentctl::service) fn link_result(
        &self,
        caller: &ControlTab,
        item: Option<&str>,
        result: &mut OpenResult,
    ) -> R<()> {
        let Some(item) = item.filter(|_| !result.tab_id.is_empty() && !result.item_linked) else {
            return Ok(());
        };
        if !self.link_opened(caller, item, &result.tab_id)? {
            result
                .notes
                .push("its item closed while it opened and does not list it".to_owned());
        }
        Ok(())
    }

    /// `#openOne`.
    async fn open_one(
        &self,
        caller: &ControlTab,
        args: &OpenOne,
        pending: PendingOpen<'_>,
        slot: Option<Slot>,
    ) -> R<OpenResult> {
        let owner = if args.reopen.as_deref().is_none_or(str::is_empty)
            && caller.device.is_none()
            && self
                .host
                .state()
                .tabs
                .iter()
                .any(|tab| tab.tab_id == caller.tab_id)
        {
            self.bots().of_folder(&caller.cwd).map(|bot| bot.id.clone())
        } else {
            None
        };
        let (follow_up, follows) = self.follow_up(caller, owner.as_deref(), args)?.unzip();
        // A review of work nobody holds is the item's own worker, isolated like any other (`open_tool` left it open).
        let own = follow_up.or_else(|| {
            (args.item.is_some() && bot_worktree(&caller.cwd, args)).then(|| OpenOne {
                worktree: Some(WorktreeArg::Flag(true)),
                ..args.clone()
            })
        });
        let args = own.as_ref().unwrap_or(args);
        let worktree_arg: Option<SpawnWorktree> = match &args.worktree {
            Some(WorktreeArg::Flag(true)) => Some(SpawnWorktree::default()),
            Some(WorktreeArg::Flag(false)) | None => None,
            Some(WorktreeArg::Spec(spec)) => Some(spec.clone()),
        };
        // `device`: absent, this computer (`Some(None)`) or a paired host.
        let mut device: Option<Option<String>> = None;
        let mut target: DeviceScope = None;
        if let Some(name) = &args.device {
            let named = self.device(name)?;
            // A paired assignment needs a first delivery before the host
            // can accept later messages. A follow-up above is not an assignment.
            if named.is_some()
                && args.item.is_some()
                && args.message.as_deref().is_none_or(|s| s.trim().is_empty())
            {
                return fail("A managed worker on a paired device needs a first message.");
            }
            let reached: Option<ControlDevice> = match named {
                Some(named) => Some(self.reach(named).await?),
                None => None,
            };
            device = Some(reached.as_ref().map(|device| device.id.clone()));
            target = Some(reached);
        }
        let mut session_path: Option<String> = None;
        // The saved session a reopen names.
        let mut reopened: Option<StoredSession> = None;
        // A reopen of a session open in a tab elsewhere: where, as the lists say it. It joins that tab (`join`).
        let mut joined: Option<String> = None;
        if let Some(reopen) = args.reopen.as_deref().filter(|reopen| !reopen.is_empty()) {
            let (found, gaps) = self.stored_session(reopen, target.as_ref()).await?;
            let Some(row) = found else {
                return Err(self.missing_reopen(caller, reopen, &target, gaps));
            };
            if row.hidden {
                return fail("The user hid that session from other agents.");
            }
            let now = self.current_row(&row).await;
            if now.hidden {
                return fail("The user hid that session from other agents.");
            }
            let open = self.live_tab(
                &self.host.state().tabs(&caller.tab_id).unwrap_or_default(),
                &now,
            );
            if let Some(open) = open {
                return fail(format!(
                    "That session is already open as {}: use it directly (momo_session_send, momo_session_read).",
                    open.tab_id
                ));
            }
            if now.history_only && now.elsewhere.is_none() {
                return fail(super::super::text::HISTORY_ONLY);
            }
            if let Some(asked) = &device
                && *asked != row.device
            {
                return fail(
                    "A saved session opens on the device it is saved on; leave device out with reopen.",
                );
            }
            if let Some(elsewhere) = &now.elsewhere {
                let computer = match now.device.as_deref().filter(|device| !device.is_empty()) {
                    Some(device) => now.device_name.as_deref().unwrap_or(device),
                    None => "this computer",
                };
                joined = Some(open_in_text(computer, elsewhere.holder.as_deref()));
            }
            if let (Some(joined), Some(true)) = (&joined, args.throwaway) {
                return fail(format!(
                    "That session is {joined}: it is not yours to throw away. Reopen it without throwaway."
                ));
            }
            let home = row
                .device
                .as_deref()
                .and_then(|id| self.host.state().device(id).cloned());
            if let Some(home) = home {
                self.reach(home).await?;
            }
            // It opens in the folder it worked in, never another: the same folder named again is no conflict.
            if let Some(folder) = &args.folder
                && folder_key(folder) != folder_key(&row.cwd)
            {
                return fail(format!(
                    "A saved session opens in the folder it worked in ({}), never another: leave folder out with reopen. To work in {folder}, open a new session there and name this one in its brief (its transcript: momo_session_read {{\"session\":\"{}\"}}).",
                    row.cwd, row.id
                ));
            }
            session_path = Some(row.path.clone());
            device = Some(row.device.clone());
            reopened = Some(row);
        }
        // Its row reads as the work it was opened for from its first frame, not "New session" until stock names it.
        let task = match (&args.message, &session_path) {
            (Some(message), None) if !message.is_empty() => {
                agent_task_title(&wrap_agent_message(message, &caller.title, None))
            }
            _ => None,
        };
        // Pre-flight: what the child needs from its backend is checked before an item is reserved, a branch or worktree
        // made, a tab opened or a prompt sent, against the backend the computer that runs it would start it on (a
        // paired host answers for itself), so a backend that cannot serve it leaves nothing behind. A backend that
        // cannot be learned refuses too; a reopened session keeps the backend it has. The checked backend is pinned
        // into the spawn (`SpawnRequest.backend`), which main refuses when its selection moved on since.
        let required = if args.item.is_some() {
            RequiredCapabilities::none().with(HarnessCapability::ManagedItems)
        } else {
            RequiredCapabilities::none()
        };
        let runs_on = device.clone().unwrap_or_else(|| caller.device.clone());
        // A new session's role pool: the role `model` names, and the `worker` role when it names none, so an open that
        // leaves `model` out spreads across Settings › Orchestration's worker pool, round robin per computer and role.
        // Main runs an empty pool on the caller's live model and effort (`workerSelection`). A `provider/id`, a model
        // id or a stock role opens no pool, and a reopen keeps the model it saved.
        let specialist = match args.model.as_deref().filter(|model| !model.is_empty()) {
            Some(model) => orchestration_role(model),
            None => Some("worker"),
        };
        let worker_route = specialist.filter(|_| session_path.is_none()).map(|role| {
            let mut mem = self.mem();
            let next = mem
                .role_slots
                .entry((runs_on.clone(), role.to_owned()))
                .or_default();
            let slot = *next;
            *next = next.wrapping_add(1);
            super::super::types::WorkerRoute {
                role: Some(role.to_owned()),
                slot,
                nature: args.message.as_deref().and_then(|brief| {
                    task_nature(brief).or_else(|| {
                        (args.throwaway == Some(true)
                            && role == "worker"
                            && crate::agent::effort::routine_check(brief))
                        .then_some("light")
                    })
                }),
            }
        });
        let requested_model = args
            .model
            .as_deref()
            .filter(|model| session_path.is_none() && runs_on.is_none() && model.contains('/'));
        let mut pinned = None;
        if !required.is_empty() && session_path.is_none() {
            let target = if runs_on.is_some() {
                "the paired computer"
            } else {
                "this computer"
            };
            let backend = self
                .host
                .spawn_backend(&caller.tab_id, runs_on.as_deref(), worker_route.as_ref(), requested_model)
                .await
                // Never echo peer errors, malformed replies or account identifiers into the tool result.
                .map_err(|error| {
                    if runs_on.is_some() && let Some(failure) = item_peer_failure(&error) {
                        return failure;
                    }
                    Fail::Other {
                        message: format!("Worker runtime lookup failed on {target}. Check the connection and Momo version."),
                        code: Some("backend_lookup_failed".into()),
                    }
                })?
                .ok_or_else(|| Fail::Other {
                    message: format!("The worker runtime could not be confirmed because {target} has no eligible account. Check the role pool and available quota."),
                    code: Some("backend_unavailable".into()),
                })?;
            if let Err(gap) = crate::agent::registry::preflight(
                backend,
                &required,
                crate::agent::registry::DEFAULT_PREFERENCE_ORDER
                    .iter()
                    .copied(),
            ) {
                return Err(Fail::Other {
                    message: gap.message(),
                    code: Some(CapabilityGap::CODE.to_owned()),
                });
            }
            pinned = Some(backend);
        }
        let paired_worker = args
            .item
            .as_deref()
            .zip(device.as_ref().and_then(Option::as_deref));
        let paired_device = paired_worker.map(|(_, host)| host.to_owned());
        let paired_item = paired_worker.is_some();
        if let Some((id, host)) = paired_worker {
            let Some(bot) = owner
                .as_deref()
                .filter(|bot| self.item_assigner(caller, bot))
            else {
                return fail("Only a registered chat of this bot can assign its items.");
            };
            let on_board = self
                .items()
                .get(id)
                .is_some_and(|item| item.bot == bot && item.is_open());
            if !on_board {
                return fail("No open item with that address on this board.");
            }
            match self.host.item_host_ready(host).await {
                Ok(true) => {}
                denied => {
                    return Err(denied
                        .err()
                        .as_ref()
                        .and_then(item_peer_failure)
                        .unwrap_or_else(|| {
                            Fail::Tool(
                                "This worker host has not confirmed item fencing support.".into(),
                            )
                        }));
                }
            }
        }
        let mut assignment = if let Some(id) = &owner {
            let guard = self.bot_moves.write().await;
            if !self.bot_caller_holds(caller, id) {
                return fail("The bot chat that asked to open this worker changed or was deleted.");
            }
            Some(guard)
        } else {
            None
        };
        ptc::check_write(self)?;
        let mut retry_rollback = false;
        let mut opening_item = if let Some(id) = &args.item {
            let Some((bot, sender)) = owner.as_deref().zip(caller.session_path.as_deref()) else {
                return fail("item works only from a bot's chat.");
            };
            if !self.item_assigner(caller, bot) {
                return fail("Only a registered chat of this bot can assign its items.");
            }
            let request = crate::agentctl::service::ITEM_OPEN_REQUEST
                .try_with(Clone::clone)
                .ok();
            let retiring = {
                let mut store = self.items();
                if let Some(item) = store
                    .get(id)
                    .filter(|item| item.bot == bot && item.is_open())
                    && let Some(work) = item.work.as_ref().filter(|w| !w.released)
                    && (work.revoked
                        || work.session.as_deref().is_some_and(|path| {
                            self.host
                                .state()
                                .deleted_at_path(path, work.device.as_deref())
                                .is_some()
                        }))
                {
                    let mut item = item.clone();
                    let mut work = work.clone();
                    if !work.revoked {
                        work.revoked = true;
                        store.commit_work(id, work.clone()).map_err(Fail::Tool)?;
                        item.work = Some(work);
                    }
                    Some(item)
                } else {
                    None
                }
            };
            if let Some(item) = retiring
                && let Some(stop) = self.stop_revoked_worker(&item)
            {
                // The retired worker's stop can take a while: other bots' Homes do not wait behind it.
                drop(assignment.take());
                stop.wait().await;
                let guard = self.bot_moves.write().await;
                ptc::check_write(self)?;
                if !self.item_assigner(caller, bot) {
                    return fail("The assigning bot chat changed.");
                }
                assignment = Some(guard);
            }
            let state = self.host.state();
            let reserved = {
                let mut store = self.items();
                let item = store
                    .get(id)
                    .filter(|item| item.bot == bot && item.is_open())
                    .ok_or_else(|| {
                        Fail::Tool("No open item with that address on this board.".into())
                    })?;
                // A predecessor not done holds the start (Orca's task-store `pending` until every dep completed).
                if let Some(why) = crate::agentctl::service::work::waits_for(&store, item) {
                    ptc::failure_code("item_blocked");
                    return fail(why);
                }
                let current = item.work.as_ref();
                if let Some((incoming, _)) = &request
                    && current.is_some_and(|w| {
                        w.retired
                            .iter()
                            .any(|(who, key)| who == sender && key == &incoming.id)
                    })
                {
                    return fail("This open request belongs to a released generation.");
                }
                if let Some(work) = current.filter(|w| !w.released) {
                    if work.requested_by != sender {
                        return fail(held_receipt(&state, work, id));
                    }
                    let retry = request.as_ref().zip(work.request.as_ref()).filter(
                        |((incoming, _), saved)| {
                            sender == work.requested_by && incoming.id == saved.id
                        },
                    );
                    if let Some(((incoming, _), saved)) = retry
                        && incoming.fingerprint != saved.fingerprint
                    {
                        return fail(
                            "This item open request was already used with different input.",
                        );
                    }
                    // The previous abort may have lost its reply. Only the
                    // identical request may finish it, never rerun it.
                    let retry = retry.is_some()
                        && work.device.as_ref() == device.as_ref().and_then(Option::as_ref)
                        && !self.mem().item_opens.contains_key(id);
                    retry_rollback = retry
                        && paired_item
                        && match work.session.as_deref() {
                            None => !work.revoked,
                            Some(path) => {
                                work.rollback_pending
                                    && state
                                        .deleted_at_path(path, work.device.as_deref())
                                        .is_none()
                                    && !state.tabs.iter().any(|t| {
                                        t.device == work.device && t.session_path == work.session
                                    })
                            }
                        }
                        && work.accepted_tab.as_ref().is_some_and(|tab| {
                            tab.strip_prefix("item-") == Some(work.effect_key.as_str())
                                && !state
                                    .tabs
                                    .iter()
                                    .any(|t| t.tab_id == *tab || t.former_ids.contains(tab))
                        });
                    if work.revoked && !retry_rollback {
                        return fail(held_receipt(&state, work, id));
                    }
                    if retry
                        && (work.accepted_tab.is_none() && !work.rollback_pending || retry_rollback)
                    {
                        Some((
                            ItemOpen {
                                item: id.clone(),
                                generation: work.generation,
                                effect_key: work.effect_key.clone(),
                            },
                            None,
                        ))
                    } else {
                        None
                    }
                } else if request.as_ref().is_some_and(|(_, resent)| *resent) {
                    return fail("No durable item reservation matches this resent open.");
                } else {
                    if let Some(w) = current
                        && w.requested_by == sender
                        && w.request
                            .as_ref()
                            .zip(request.as_ref())
                            .is_some_and(|(old, (new, _))| old.id == new.id)
                    {
                        return fail("This open request belongs to a released generation.");
                    }
                    let generation = current
                        .map_or(Some(1), |w| w.generation.checked_add(1))
                        .ok_or_else(|| Fail::Tool("No more item generations.".into()))?;
                    let mut retired = current.map(|w| w.retired.clone()).unwrap_or_default();
                    if let Some((w, r)) = current.and_then(|w| Some((w, w.request.as_ref()?))) {
                        retired.push((w.requested_by.clone(), r.id.clone()));
                    }
                    let revoked_workers = current
                        .map(ItemWork::revoked_workers_for_successor)
                        .unwrap_or_default();
                    let replaced = current.cloned();
                    let mut random = [0; 16];
                    crate::sys::random(&mut random).map_err(|e| Fail::other(e.to_string()))?;
                    let effect = ItemOpen {
                        item: id.clone(),
                        generation,
                        effect_key: crate::hex(&random),
                    };
                    store
                        .commit_work(
                            id,
                            ItemWork {
                                origin: args.group_origin.clone(),
                                review: specialist == Some("review"),
                                device: device.clone().flatten(),
                                released: false,
                                revoked: false,
                                rollback_pending: false,
                                process_tag: None,
                                retired,
                                revoked_workers,
                                generation: effect.generation,
                                effect_key: effect.effect_key.clone(),
                                accepted_tab: None,
                                requested_by: sender.to_owned(),
                                request: request.map(|(key, _)| key),
                                session: None,
                            },
                        )
                        .map_err(Fail::Tool)?;
                    Some((effect, Some(replaced)))
                }
            };
            let Some((effect, replaced)) = reserved else {
                let opening = self.mem().item_opens.get(id).cloned();
                drop(assignment);
                if let Some(opening) = opening {
                    opening.wait().await;
                }
                ptc::check_write(self)?;
                if !self.item_assigner(caller, bot) {
                    return fail("The assigning bot chat changed.");
                }
                let state = self.host.state();
                let mut store = self.items();
                let mut work = store
                    .get(id)
                    .filter(|item| item.bot == bot && item.is_open())
                    .and_then(|item| item.work.clone())
                    .ok_or_else(|| Fail::Tool("The item's reservation changed.".into()))?;
                if work.session.is_none()
                    && let Some(accepted) = &work.accepted_tab
                {
                    let mut matches = state.tabs.iter().filter(|tab| {
                        tab.device == work.device
                            && !tab.viewing
                            && !tab.session_moved
                            && tab.opened_by_session.as_ref() == Some(&work.requested_by)
                            && (tab.tab_id == *accepted || tab.former_ids.contains(accepted))
                    });
                    if let Some(tab) = matches.next()
                        && let Some(path) = tab.session_path.as_ref()
                        && !path.is_empty()
                        && matches.next().is_none()
                    {
                        work.session = Some(path.clone());
                        if work.device.is_none() {
                            work.process_tag = tab.process_tag.clone();
                        }
                        store.commit_work(id, work.clone()).map_err(Fail::Tool)?;
                    }
                }
                if work.requested_by != sender {
                    return fail(held_receipt(&state, &work, id));
                }
                return Ok(OpenResult {
                    held: Some(held_receipt(&state, &work, id)),
                    ..Default::default()
                });
            };
            self.mem().item_opens.insert(id.clone(), Flight::new());
            Some(OpeningItem {
                control: self,
                id,
                effect,
                replaced,
                pending_local: !paired_item,
            })
        } else {
            None
        };
        // A spawn waits on a window, a worktree or the network, for minutes at worst: it runs without the bot lock,
        // so every other bot's Home (`open_home_chat`) and paired `homeChat` keeps answering. The assigning chat is
        // checked again under the lock once it returns.
        drop(assignment);
        if opening_item.is_some() {
            self.items_v2_changed(true, true);
        }
        ptc::check_write(self)?;
        if retry_rollback
            && let (Some(open), Some(device)) = (&opening_item, paired_device.as_deref())
        {
            return fail(
                if matches!(open.rollback(device, None).await, Ok(Some(_))) {
                    "The earlier failed launch was rolled back. Use a new request to start this item."
                } else {
                    "The worker host did not confirm rollback. The assignment remains reserved."
                },
            );
        }
        let spawned = self
            .host
            .spawn_with_slot(
                &caller.tab_id,
                slot.as_ref(),
                &SpawnRequest {
                    resume_handle: None,
                    item_open: opening_item.as_ref().map(|open| open.effect.clone()),
                    folder: if session_path.is_some() {
                        None
                    } else {
                        args.folder.clone()
                    },
                    worktree: worktree_arg,
                    device,
                    session_path: session_path.clone(),
                    restore_saved: session_path.is_some() && args.restore == Some(true),
                    task,
                    join: joined.is_some(),
                    backend: pinned,
                    worker_route,
                    requested_model: requested_model.map(str::to_owned),
                },
            )
            .await;
        drop(pending);
        if let Some(open) = opening_item.as_mut().filter(|o| o.pending_local) {
            open.pending_local = false;
            if let Err(error) = &spawned
                && !uncertain_delivery(error)
                && !error.has_code("already_open")
                && (matches!(error, Fail::FolderMissing { .. })
                    || matches!(error, Fail::Other { code: Some(code), .. }
                        if !matches!(code.as_str(), "port_closed" | "port_answer")))
            {
                if let Some(previous) = open.replaced.take() {
                    self.items()
                        .undo_work(open.id, &open.effect.effect_key, previous)
                        .map_err(Fail::Tool)?;
                }
                open.release_failed_local()?;
            }
        }
        let spawned = match spawned {
            Ok(spawned) => spawned,
            Err(Fail::FolderMissing { folder, saved }) => {
                let (Some(reopen), Some(reopened)) = (args.reopen.as_deref(), &reopened) else {
                    return Err(Fail::FolderMissing { folder, saved });
                };
                if reopen.is_empty() {
                    return Err(Fail::FolderMissing { folder, saved });
                }
                return fail(self.folder_gone(
                    &folder,
                    saved.as_ref(),
                    reopen,
                    &reopened.path,
                    reopened.device.as_deref(),
                    Wanted::Reopen,
                ));
            }
            Err(error) => {
                if let Some(open) = &opening_item {
                    let accepted = paired_item
                        && !error.has_code("already_open")
                        && self
                            .items()
                            .get(open.id)
                            .and_then(|i| i.work.as_ref())
                            .is_some_and(|w| {
                                w.effect_key == open.effect.effect_key
                                    && w.accepted_tab.is_some()
                                    && w.session.is_none()
                            });
                    if let Some(device) = paired_device.as_deref()
                        && (accepted || error.has_code("item_registration_failed"))
                    {
                        if !matches!(open.rollback(device, None).await, Ok(Some(_))) {
                            return fail(
                                "The worker host did not confirm rollback. The assignment remains reserved.",
                            );
                        }
                    } else if let Some(previous) = open.replaced.clone()
                        && (error.has_code(BACKEND_CHANGED)
                            || paired_item
                                && [
                                    "unsupported",
                                    "remote_blocked",
                                    "remote_unknown_device",
                                    "remote_path_unavailable",
                                    "spawn_folder",
                                    "tab_closed",
                                ]
                                .iter()
                                .any(|code| error.has_code(code)))
                    {
                        self.items()
                            .undo_work(open.id, &open.effect.effect_key, previous)
                            .map_err(Fail::Tool)?;
                    }
                }
                if paired_item && let Some(failure) = item_peer_failure(&error) {
                    return Err(failure);
                }
                return Err(error);
            }
        };
        let tab_id = spawned.tab_id.clone();
        // Another tab can take the session between current_row and spawn. An
        // attachment is a view, even when the earlier list showed no holder.
        if session_path.is_some() && spawned.attached && joined.is_none() {
            joined = Some("already open".into());
        }
        if let Some(open) = &opening_item
            && !self
                .items()
                .get(open.id)
                .and_then(|item| item.work.as_ref())
                .is_some_and(|work| {
                    work.authorized()
                        && work.effect_key == open.effect.effect_key
                        && work.accepted_tab.as_ref() == Some(&tab_id)
                })
        {
            let item = self.items().get(open.id).cloned();
            if let Some(item) = item {
                self.stop_revoked_worker(&item);
            }
            return fail(
                "The worker host did not confirm the reserved open; no first message was sent.",
            );
        }
        let worktree = spawned.worktree.clone();
        // The spawn ran without the bot lock: the bot may have been moved or deleted, or its chat closed, meanwhile.
        // An item's open keeps its own answer; any other worker no longer owned goes the way a failed set-up does.
        let bot_spawn = match owner.as_deref() {
            Some(id) => {
                let assignment = self.bot_moves.write().await;
                let owned = if opening_item.is_some() {
                    let assigned = self.item_assigner(caller, id);
                    if !assigned && !paired_item {
                        return fail("The assigning bot chat changed during the open.");
                    }
                    assigned
                } else {
                    self.bot_caller_holds(caller, id)
                };
                let recorded = if owned {
                    // A retry of the original reservation must follow that
                    // generation even if it arrived during a later question.
                    let origin = match &opening_item {
                        Some(open) => self
                            .items()
                            .get(open.id)
                            .and_then(|row| row.work.as_ref())
                            .filter(|work| work.effect_key == open.effect.effect_key)
                            .and_then(|work| work.origin.clone()),
                        None => args.group_origin.clone(),
                    };
                    Some((
                        id,
                        self.record_bot_spawn(
                            id,
                            caller,
                            &tab_id,
                            target
                                .as_ref()
                                .and_then(Option::as_ref)
                                .map(|host| host.id.as_str()),
                            worktree
                                .as_ref()
                                .map(|tree| tree.path.as_str())
                                .or(args.folder.as_deref())
                                .unwrap_or(&caller.cwd),
                            origin,
                        )?,
                    ))
                } else {
                    None
                };
                drop(assignment);
                recorded.map(Some).ok_or(())
            }
            None => Ok(None),
        };
        let set_up = match bot_spawn {
            Ok(bot_spawn) => {
                // A session joined where it is open stays whoever's it was: never "opened by you".
                if joined.is_none() {
                    self.opened_add(&caller.tab_id, &tab_id);
                }
                if let Some(key) = crate::agentctl::service::call_key()
                    && let Some(mut journal) = self.calls()
                    && let Err(error) = journal.note(&key, &tab_id)
                {
                    eprintln!("[call-journal] opened tab not noted: {error}");
                }
                self.set_up(
                    caller,
                    args,
                    follows.as_ref(),
                    &spawned,
                    session_path.is_some(),
                    joined.as_deref(),
                    bot_spawn,
                )
                .await
            }
            Err(()) => Err(Fail::Tool(
                "The bot chat that asked to open this worker changed or was deleted while it opened.".into(),
            )),
        };
        let error = match set_up {
            Ok(result) => return Ok(result),
            Err(error) => error,
        };
        // A failed message must leave an existing holder and its opener untouched.
        if spawned.kept_holder(
            self.host
                .state()
                .tabs
                .iter()
                .find(|tab| tab.tab_id == tab_id),
        ) {
            return Err(error);
        }
        // A missing first delivery receipt is not proof of rejection. Leave
        // the tab, reservation and outbox together for the reconnect sweep.
        if paired_item && uncertain_delivery(&error) {
            return Err(error);
        }
        // A child that cannot be set up does not linger half-configured, nor does the worktree made for it.
        self.opened_delete(&caller.tab_id, &tab_id);
        self.mem().throwaway.remove(&tab_id);
        self.skills.relock().forget_review(&tab_id);
        let target = self
            .host
            .state()
            .tabs(&caller.tab_id)
            .and_then(|tabs| tabs.into_iter().find(|tab| tab.tab_id == tab_id));
        if paired_item
            && target
                .as_ref()
                .is_some_and(|tab| tab.device != paired_device || !tab.still_new_worker())
        {
            return fail("The worker's tab or device changed during startup. Its files were kept.");
        }
        if worktree.is_none() && !paired_item {
            // Closed in the background: the caller is not kept waiting for a tab that is going. The close starts
            // here, before the open answers (its ask of the window or main's release is sent first, as the
            // TypeScript's call ran to its first await), and goes on by itself.
            let control = self.clone();
            let (caller_id, closing_id) = (caller.tab_id.clone(), tab_id.clone());
            let wait_ms = self.tuning.close_wait_ms;
            let mut closing = Box::pin(async move {
                let _ = control
                    .close_tab(
                        &caller_id,
                        &closing_id,
                        CloseHow {
                            auto: false,
                            expected_turn: None,
                            wait_ms,
                            cleared: false,
                        },
                    )
                    .await;
            });
            tokio::select! {
                biased;
                () = &mut closing => {}
                () = std::future::ready(()) => {
                    tokio::spawn(closing);
                }
            }
            return Err(error);
        }
        let message = error.message();
        // Its worktree goes only once the tab is gone and its omp has exited (it works there until then): a tab
        // still open (the window kept it, or it is slow to close) works there, so the worktree stays and is named.
        let closed = self
            .close_tab(
                &caller.tab_id,
                &tab_id,
                CloseHow {
                    auto: false,
                    expected_turn: None,
                    wait_ms: self.tuning.close_wait_ms,
                    cleared: false,
                },
            )
            .await
            .unwrap_or(TabClose::Kept);
        if let (Some(open), Some(device)) = (&opening_item, paired_device.as_deref()) {
            if closed == TabClose::Closed
                && matches!(
                    open.rollback(device, worktree.as_ref()).await,
                    Ok(Some(WorktreeRemoval::Removed))
                )
            {
                return Err(error);
            }
            return fail(format!(
                "{message} The worker host did not confirm full cleanup. Its reservation and files may remain."
            ));
        }
        let Some(made) = worktree else {
            return Err(error);
        };
        let tab_device = target.and_then(|tab| tab.device);
        if closed != TabClose::Closed {
            return Err(Fail::other(format!(
                "{message} (its tab is still open, so its worktree {} and branch {} were kept)",
                made.path, made.branch
            )));
        }
        if let Some(open) = &opening_item
            && !uncertain_delivery(&error)
        {
            open.release_failed_local()?;
        }
        let removal = self
            .host
            .discard_worktree(&made.reference(), tab_device.as_deref())
            .await
            .ok()
            .flatten();
        if removal == Some(WorktreeRemoval::Removed) {
            return Err(error);
        }
        Err(Fail::other(match removal {
            Some(WorktreeRemoval::BranchKept) => format!(
                "{message} (its worktree {} was removed; git kept the branch {})",
                made.path, made.branch
            ),
            _ => format!(
                "{message} (git kept its worktree {} and branch {}: something changed there or it is in use)",
                made.path, made.branch
            ),
        }))
    }

    /// The part of `#openOne` that can fail once the tab exists: wait for it, set it up, send its first message.
    #[allow(clippy::too_many_arguments)]
    async fn set_up(
        &self,
        caller: &ControlTab,
        args: &OpenOne,
        // The item whose work it looks at (`follow_up`).
        follows: Option<&ReviewTarget>,
        spawned: &crate::agentctl::service::types::Spawned,
        reopened: bool,
        joined: Option<&str>,
        bot_spawn: Option<(&str, bool)>,
    ) -> R<OpenResult> {
        let tab_id = spawned.tab_id.as_str();
        let worktree = &spawned.worktree;
        self.when_ready(tab_id, &caller.tab_id, None).await?;
        ptc::check_write(self)?;
        let mut send = self.open_commands(tab_id, &caller.tab_id);
        let mut notes: Vec<String> = Vec::new();
        // What sets the child up before its first message, each with what it does (for its error).
        let mut setup: Vec<(&str, Value)> = Vec::new();
        // Journaled in the child, so its main agent gets the worker contract (gui-bridge agent-control.ts) from its
        // first turn on, across relaunches; a session the user opened (and reopened here) never carries it.
        if let Some(joined) = joined {
            notes.push(format!(
                "joined: it is {joined}, so this tab views that one (no second omp, not your child)"
            ));
        } else if reopened {
            notes.push("reopened".to_owned());
        } else {
            let from = if caller.title.is_empty() {
                "another session"
            } else {
                &caller.title
            };
            let mut worker = json!({ "type": "agent_control_worker", "from": from });
            // An omitted flag (including legacy opens) never opts out of checkout isolation.
            if worktree.is_none() && matches!(args.worktree, Some(WorktreeArg::Flag(false))) {
                worker["worktree"] = false.into();
                // Its own bot's chat asked for it. Not told to a paired computer: it takes no field it does not know.
                let here = (self.host.state().tabs.iter())
                    .any(|tab| tab.tab_id == tab_id && tab.device.is_none());
                if bot_spawn.is_some() && here {
                    worker["bot"] = true.into();
                }
            }
            if args.item.is_some() {
                worker["managed"] = true.into();
                if crate::remote::devices::tab::is_item_tab(tab_id) {
                    worker["itemTab"] = tab_id.into();
                }
            }
            setup.push(("Marking the session as a worker", worker));
        }
        if let Some(model) = &spawned.selected_model {
            notes.push(format!("model {model}"));
        } else if let Some(wanted) = args
            .model
            .as_deref()
            .filter(|model| !model.is_empty() && (reopened || orchestration_role(model).is_none()))
        {
            let (model, level) = self.resolve_model(&mut send, wanted).await?;
            setup.push(("Setting the model", set_model_command(&model)));
            if let Some(level) = level {
                setup.push((
                    "Setting the thinking level",
                    json!({"type":"set_thinking_level","level":level}),
                ));
            }
            notes.push(format!("model {}/{}", model.provider, model.id));
        }
        if let Some(worktree) = worktree {
            notes.push(format!("worktree {}", worktree.branch));
            // Made from the parent's HEAD (the default) it starts at where it lands: nothing to read.
            let based = matches!(
                &args.worktree,
                Some(WorktreeArg::Spec(SpawnWorktree { base: Some(base), .. })) if base != "HEAD"
            );
            if based && !reopened && joined.is_none() {
                notes.extend(self.starts_behind(&caller.tab_id, tab_id, worktree).await);
            }
        }
        if let Some(prepared) = spawned
            .prepared
            .as_deref()
            .filter(|prepared| !prepared.is_empty())
        {
            notes.push(prepared.to_owned());
        }
        let message = args
            .message
            .as_deref()
            .filter(|message| !message.is_empty());
        // Kept (send-outbox.json) before any of it goes out: a quit between this tab and its first message (an update's
        // restart, 19 Nov 2026) left a child "not started", untitled and without its brief. The sweep then hands the
        // setup and the message to the child's next omp once (`redeliver_sends`, `Owed::prompt`), after the relaunch.
        let mut child = self
            .host
            .state()
            .tabs(&caller.tab_id)
            .and_then(|tabs| tabs.into_iter().find(|tab| tab.tab_id == tab_id));
        if bot_spawn.is_some() && child.as_ref().is_none_or(|tab| !tab.still_new_worker()) {
            return Ok(OpenResult {
                error: Some("The new worker's tab changed during startup.".to_owned()),
                ..Default::default()
            });
        }
        let inherit_veto = !reopened
            && joined.is_none()
            && child.as_ref().is_some_and(|tab| tab.device.is_none())
            && self.private_opener(caller);
        // A CLI such as Antigravity issues its pending conversation address
        // when marked as a worker. Obtain it before parking the first prompt.
        let mut marked = false;
        if let Some(tab) = child.as_mut()
            && tab.session_path.as_deref().is_none_or(str::is_empty)
            && (inherit_veto
                || tab.setup_pending
                || matches!(bot_spawn, Some((_, true)))
                || args.item.is_some())
        {
            // A paired host asks this owner for its lease on the worker
            // marker. Bind the address here before sending that marker.
            if !(tab.device.is_some() && args.item.is_some())
                && let Some((what, worker)) = setup.first()
                && worker["type"] == "agent_control_worker"
            {
                send.setup(what, worker).await?;
                marked = true;
            }
            let reply = send.send(json!({ "type": "get_state" })).await?;
            tab.session_path = response_data(&reply, "Reading the new worker's session file")?
                .get("sessionFile")
                .and_then(Value::as_str)
                .filter(|path| !path.is_empty())
                .map(str::to_owned);
        }
        // Persist the local veto before the first prompt can reach the outbox.
        if inherit_veto
            && let Some(tab) = &child
            && self.inherit_home_veto(tab).is_err()
        {
            return fail("Momo could not save the new worker's learning preference.");
        }
        // Bind the reservation, item and outbox to the same confirmed address.
        if let Some((id, true)) = bot_spawn
            && let Some(tab) = &child
            && let Some(path) = tab.session_path.as_deref()
            && !self.bind_bot_spawn(id, caller, tab, path).await
        {
            return Ok(OpenResult {
                error: Some("The worker's assignment changed during startup.".to_owned()),
                ..Default::default()
            });
        }
        // The first message as the child gets it: a goal's objective goes as stock's `set_goal`, which starts the
        // objective turn itself; anything else as a prompt carrying its dispatch.
        let dispatch_number = match message {
            Some(_) if args.mode.as_deref() != Some("goal") => {
                let owed = child
                    .as_ref()
                    .and_then(|tab| {
                        Some(
                            self.send_outbox
                                .as_ref()?
                                .last_dispatch(tab.session_path.as_deref()?, tab.device.as_deref()),
                        )
                    })
                    .unwrap_or_default();
                Some(self.mailbox.next(tab_id, owed).map_err(Fail::Tool)?)
            }
            _ => None,
        };
        // Enrich the delivered brief before wrapping and journaling it. The
        // objective, task title and dispatch marker retain their original roles.
        let mut binding_warnings = Vec::new();
        let skills = if !args.skills.is_empty() || !args.mcp.is_empty() {
            let Some(tab) = child.as_ref().filter(|t| {
                t.still_new_worker() && t.device.is_none() && joined.is_none() && !reopened
            }) else {
                return fail("Skills and MCP bindings require a new local worker.");
            };
            let (servers, mut warnings) = self.worker_mcp_bindings(caller, tab, &args.mcp).await;
            let (procedures, unavailable) = self.worker_skills(caller, tab, &args.skills).await;
            warnings.extend(unavailable);
            let mut sections = vec!["<momo-bot-note>".to_owned()];
            if !procedures.is_empty() {
                sections.push(procedures);
            }
            if !args.mcp.is_empty() {
                sections.push(format!(
                    "MCP bindings {} (existing permissions only)",
                    json!(servers)
                ));
            }
            sections.extend(warnings.iter().cloned());
            binding_warnings = warnings;
            sections.push("</momo-bot-note>".to_owned());
            sections.join("\n")
        } else {
            match (bot_spawn, child.as_ref(), message) {
                (Some(_), Some(tab), Some(text)) if !reopened && joined.is_none() => {
                    self.bot_skill_context(caller, text, Some(tab)).await
                }
                _ => String::new(),
            }
        };
        let mut first = message.map(|message| {
            let enriched;
            let brief = if skills.is_empty() {
                message
            } else {
                enriched = format!("{message}\n\n{skills}");
                &enriched
            };
            let Some(number) = dispatch_number else {
                let prompt = caller.wrap_message(brief, &caller.title, None);
                return (
                    None,
                    json!({ "type": "set_goal", "objective": message, "message": prompt }),
                );
            };
            let dispatch = format!("d{number}");
            let command = json!({
                "type": "prompt",
                "message": caller.wrap_message(
                    &with_dispatch(brief, Some(&dispatch), None),
                    &caller.title,
                    Some(&dispatch),
                ),
                "streamingBehavior": "followUp",
            });
            (Some(dispatch), command)
        });
        let mut receipt = None;
        if let Some(id) = &args.item {
            if !bot_spawn.is_some_and(|(bot, _)| self.item_assigner(caller, bot)) {
                return fail("The assigning bot chat changed.");
            }
            let path = child
                .as_ref()
                .and_then(|tab| tab.session_path.clone())
                .filter(|path| !path.is_empty())
                .ok_or_else(|| Fail::Tool("The managed worker has no saved address.".into()))?;
            let mut store = self.items();
            let mut work = store
                .get(id)
                .filter(|item| item.is_open())
                .and_then(|item| item.work.clone())
                .filter(|work| {
                    work.authorized()
                        && work.accepted_tab.as_deref() == Some(tab_id)
                        && child.as_ref().is_some_and(|tab| work.device == tab.device)
                        && work.session.is_none()
                        && Some(&work.requested_by) == caller.session_path.as_ref()
                })
                .ok_or_else(|| Fail::Tool("The item's reservation changed.".into()))?;
            if work.device.is_some()
                && let Some((_, command)) = &mut first
            {
                command["itemFirst"] = tab_id.into();
            }
            work.session = Some(path);
            if work.device.is_none() {
                work.process_tag = child.as_ref().and_then(|tab| tab.process_tag.clone());
            }
            receipt = Some(work.receipt_open_as(id, Some(tab_id)));
            store.commit_work(id, work).map_err(Fail::Tool)?;
        }
        // A managed open shows its assignment receipt in place of normal notes.
        if !binding_warnings.is_empty() {
            if let Some(line) = &mut receipt {
                line.push('\n');
                line.push_str(&binding_warnings.join("\n"));
            } else {
                notes.extend(binding_warnings);
            }
        }
        // The reviewer may finish before another member of this batch even
        // starts. Bind the assignment before a prompt can reach the outbox.
        if let (Some(target), Some(tab)) = (follows, child.as_ref())
            && tab.device.is_none()
        {
            self.still_open(follows)?;
            self.skills.relock().pin_review(tab, target);
        }
        let kept = match (&self.send_outbox, &first, joined, message, child) {
            (Some(outbox), Some((dispatch, command)), None, Some(message), Some(child)) => {
                child.session_path.clone().map(|path| {
                    let mark = dispatch
                        .as_deref()
                        .map_or_else(|| format!("open-goal:{tab_id}"), dispatch_mark);
                    let mut entry = OutboxSend::new(
                        mark,
                        dispatch_number,
                        path,
                        child.device.clone(),
                        caller
                            .session_path
                            .clone()
                            .unwrap_or_else(|| caller.tab_id.clone()),
                        message.to_owned(),
                        command["message"].as_str().unwrap_or(message).to_owned(),
                        self.now(),
                    );
                    entry.from_device = caller.device.clone().filter(|device| !device.is_empty());
                    entry.before = setup.iter().map(|(_, command)| command.clone()).collect();
                    entry.goal = dispatch.is_none();
                    (outbox, entry)
                })
            }
            _ => None,
        };
        let mut setup_pending = false;
        let mut item_linked = false;
        let steps = async {
            ptc::check_write(self)?;
            // A disconnect during the worker marker can leave the outbox
            // responsible for the entire first turn, including setup.
            if let Some(item) = args.item.as_deref()
                && crate::remote::devices::tab::is_item_tab(tab_id)
            {
                if !self.link_opened(caller, item, tab_id)? {
                    return fail("The item closed before the first message.");
                }
                item_linked = true;
            }
            if let Some((outbox, entry)) = &kept {
                outbox.try_keep(entry.clone()).map_err(Fail::Tool)?;
                self.cancel_finish(tab_id);
            }
            if let Some(number) = dispatch_number {
                self.mailbox.issue(tab_id, number as u64);
            }
            for (what, command) in setup.iter().skip(usize::from(marked)) {
                send.setup(what, command).await?;
            }
            ptc::check_write(self)?;
            self.still_open(follows)?;
            // Before its first message: a quick lookup may end before this call returns.
            if args.throwaway == Some(true) {
                self.mem().throwaway.insert(tab_id.to_owned());
                notes.push(
                    "throwaway: the tab closes after safe delivery. The conversation stays saved."
                        .to_owned(),
                );
            }
            // Inspect readiness inside the receiver's lane. Either setup
            // already finished and we send here, or its completion takes the
            // lane next and drains the saved messages in dispatch order.
            setup_pending = self
                .host
                .state()
                .tabs
                .iter()
                .any(|tab| tab.tab_id == tab_id && tab.setup_pending);
            let Some((dispatch, command)) = &first else {
                return Ok(());
            };
            if setup_pending {
                if kept.is_none() {
                    // A backend with no address until the first turn cannot
                    // join the outbox yet. The pool still gates that turn.
                    let control = self.clone();
                    let caller = caller.tab_id.clone();
                    let tab = tab_id.to_owned();
                    let command = command.clone();
                    tokio::spawn(async move {
                        let result = control.open_commands(&tab, &caller).send(command).await;
                        if let Err(error) =
                            result.and_then(|r| response_data(&r, "Starting the worker"))
                        {
                            control
                                .host
                                .trouble(&caller, None, &format!("open-{tab}"), &error.message())
                                .await;
                        }
                    });
                }
                return Ok(());
            }
            // The omp it is handed to: that one holds it from now on, so the sweep never hands it there again.
            let instance = match (&kept, dispatch) {
                (Some((_, entry)), Some(_)) => self
                    .host
                    .sent_marks(tab_id, std::slice::from_ref(&entry.mark))
                    .await
                    .ok()
                    .flatten()
                    .and_then(|answer| sent_answer(&answer))
                    .map(|answer| answer.instance),
                _ => None,
            }
            .unwrap_or_else(|| format!("tab:{tab_id}"));
            self.still_open(follows)?;
            let answer = send.send(command.clone()).await?;
            // A submitted turn can lose just its reply. Preserve this code
            // before response_data turns an unsuccessful RPC into text.
            if command.get("itemFirst").is_some() && answer.unanswered() {
                return Err(Fail::Other {
                    message:
                        "The host did not confirm the first message. It may already be running."
                            .into(),
                    code: Some("rpc_delivery_unknown".into()),
                });
            }
            if dispatch.is_none() {
                response_data(&answer, "Setting the goal")?;
                notes.push("goal set".to_owned());
            } else {
                response_data(&answer, "Sending the first message")?;
            }
            if let Some((outbox, entry)) = &kept {
                // A goal's entry holds no marker its journal could show: done once stock took it.
                if entry.goal {
                    outbox.settle(&entry.session_path, entry.device.as_deref(), &entry.mark);
                } else {
                    outbox.handed(entry, &instance);
                }
            }
            Ok::<(), Fail>(())
        };
        let done = match &kept {
            Some((outbox, entry)) => {
                outbox
                    .lane(
                        &receiver_key(&entry.session_path, entry.device.as_deref()),
                        steps,
                    )
                    .await
            }
            None => steps.await,
        };
        if let (Err(error), Some((outbox, entry))) = (&done, &kept)
            && !(crate::remote::devices::tab::is_item_tab(tab_id) && uncertain_delivery(error))
        {
            // The open fails and its child goes: nothing is owed to it.
            outbox.settle(&entry.session_path, entry.device.as_deref(), &entry.mark);
        }
        done?;
        if !reopened && joined.is_none() && first.is_none() {
            self.mailbox.opened_without_work(tab_id);
        }
        Ok(OpenResult {
            tab_id: tab_id.to_owned(),
            item_linked,
            error: None,
            uncertain: false,
            notes,
            worktree: worktree.as_ref().map(|worktree| worktree.branch.clone()),
            started: args.message.is_some(),
            setup_pending,
            where_: None,
            held: receipt,
            queued: None,
        })
    }

    /// As with an inline checkout, a failed setup is reported and the worker
    /// still gets the assignment. Only its opener receives the hook log tail.
    pub async fn worker_setup_failed(&self, tab: &str, message: &str) {
        let state = self.host.state();
        if let Some(opener) = state.parent_of(tab) {
            self.host
                .trouble(
                    opener,
                    None,
                    &format!("worker-setup-{tab}"),
                    &format!(
                        "Worktree setup failed for {tab}. The worker can still run. {message}"
                    ),
                )
                .await;
        }
    }

    /// How far a new worktree already starts behind where its branch lands (a `base` older than the parent's HEAD),
    /// as an open note; none when it does not or its branch cannot be read (that never fails the open).
    async fn starts_behind(
        &self,
        caller_tab_id: &str,
        tab_id: &str,
        worktree: &crate::agentctl::service::types::TabWorktree,
    ) -> Option<String> {
        let device = self
            .host
            .state()
            .tabs(caller_tab_id)
            .and_then(|tabs| tabs.into_iter().find(|tab| tab.tab_id == tab_id))
            .and_then(|tab| tab.device);
        let facts = self
            .host
            .branch_facts(&worktree.reference(), device.as_deref())
            .await
            .ok()?;
        (facts.commits_behind > 0).then(|| {
            format!(
                "the worktree starts {} commit{} behind {}",
                facts.commits_behind,
                if facts.commits_behind == 1 { "" } else { "s" },
                facts.comparison_base().unwrap_or("the parent's HEAD")
            )
        })
    }

    /// `#openText`.
    pub(in crate::agentctl::service) fn open_text(results: &[OpenResult]) -> String {
        let mut lines: Vec<String> = results
            .iter()
            .map(|result| {
                if let Some(receipt) = result.held.as_ref().or(result.queued.as_ref()) {
                    return receipt.clone();
                }
                if result.tab_id.is_empty() {
                    return format!(
                        "Could not open a session: {}",
                        result.error.as_deref().unwrap_or("undefined")
                    );
                }
                format!(
                    "Opened session {}{}{}. {}",
                    result.tab_id,
                    result
                        .where_
                        .as_ref()
                        .map_or_else(String::new, |where_| format!(" in {where_}")),
                    if result.notes.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", result.notes.join(", "))
                    },
                    if result.started && result.setup_pending {
                        "Worktree setup is running. Your message is queued for its first turn.".to_owned()
                    } else if result.started {
                        "It is working on your message.".to_owned()
                    } else {
                        format!(
                            "It is idle; give it work with momo_session_send {{\"session\":\"{}\",\"message\":\"…\"}}.",
                            result.tab_id
                        )
                    }
                )
            })
            .collect();
        let ids: Vec<&str> = results
            .iter()
            .filter(|result| !result.tab_id.is_empty() && result.held.is_none())
            .map(|result| result.tab_id.as_str())
            .collect();
        if !ids.is_empty() && results.iter().any(|result| result.started) {
            lines.push(format!(
                "They report back to you with momo_report (done, question): end your turn and you are woken. To block now instead: momo_session_result {{\"sessions\":{},\"wait\":true}}.",
                serde_json::to_string(&ids).unwrap_or_default()
            ));
        }
        lines.join("\n")
    }

    /// `momo_session_open`: the `T.open` arm of `#dispatch`.
    pub(in crate::agentctl::service) async fn open_tool(
        &self,
        caller: &ControlTab,
        tabs: &[ControlTab],
        args: OpenArgs,
    ) -> R<String> {
        let OpenArgs {
            sessions,
            show,
            single,
        } = args;
        if sessions.is_some() && single.item.is_some() {
            return fail("Give each worker its own item in sessions[].");
        }
        let mut items = sessions.unwrap_or_else(|| vec![single]);
        // Validate the whole batch before looking up items, reserving slots or spawning any sibling.
        if items
            .iter()
            .any(|one| one.item.is_some() && one.reopen.is_some())
        {
            return fail(super::super::desktop::args::ITEM_REOPEN);
        }
        // What the caller wrote itself, before a bot's own model stands in below: a `provider/id` that skips a set
        // Settings › Orchestration pool gets a note back, so a bot that slipped into writing model names corrects itself.
        let bypass_note = self.bots().profile().and_then(|profile| {
            let config = crate::accounts::AccountRegistry::load_orchestration_readonly(profile);
            items
                .iter()
                .filter(|item| item.reopen.is_none() && item.device.is_none())
                .find_map(|item| pool_bypass_note(item.model.as_deref(), &config))
        });
        // From a bot's chat: an open names the item it works on. One that names no model goes to the worker pool like any
        // open (`open_one`), and runs on the chat's live selection only while that pool is empty.
        let bot = self
            .bot_of_folder(&caller.cwd)
            .filter(|_| caller.device.is_none());
        let outside = self.host.state().outside_caller(&caller.tab_id).is_some();
        // A caller outside Momo has no live selection: the bot's own model stands in for it, never for this computer's
        // worker pool.
        let worker_pool = outside
            && bot.is_some()
            && self.bots().profile().is_some_and(|profile| {
                has_worker_pool(
                    &crate::accounts::AccountRegistry::load_orchestration_readonly(profile),
                )
            });
        // Capture once for the whole batch. Looking up the active turn again
        // when the host queue drains could attach a different question.
        let origin = bot
            .as_ref()
            .and_then(|bot| self.item_origin(caller, &bot.id));
        let mut addressed = std::collections::HashSet::new();
        for item in &mut items {
            if item.reopen.is_none() {
                item.group_origin.clone_from(&origin);
            }
            if (!item.skills.is_empty() || !item.mcp.is_empty())
                && (item.message.as_deref().is_none_or(|s| s.trim().is_empty())
                    || item.reopen.is_some()
                    || caller.device.is_some()
                    || outside
                    || item.device.as_deref().is_some_and(|d| d != "local"))
            {
                return fail(
                    "Skills and MCP bindings require a first message for a new local worker.",
                );
            }
            if let Some(key) = item.item.as_deref() {
                let Some(bot) = &bot else {
                    return fail("item works only from a bot's chat.");
                };
                let store = self.items();
                let found = store.write_address(&bot.id, key).map_err(Fail::Tool)?;
                if !found.visible_at(self.now()) {
                    return fail(format!(
                        "No item \"{key}\" of the bot {}. momo_item {{\"action\":\"list\"}} lists them.",
                        bot.name
                    ));
                }
                if !addressed.insert(found.id.clone()) {
                    return fail(
                        "Give each worker a different item; the same item cannot open two workers.",
                    );
                }
                item.item = Some(found.id.clone());
            }
            if outside
                && item.reopen.is_none()
                && item.model.as_deref().is_none_or(str::is_empty)
                && !(worker_pool && item.device.is_none())
            {
                item.model = bot.as_ref().and_then(|bot| bot.model.clone());
            }
            // A review of an item is decided where it opens: only there is it known whose checkout it reads (`open_one`).
            if let Some(bot) = &bot
                && !(item.item.is_some() && follows_up(item))
                && bot_worktree(&bot.folder, item)
            {
                item.worktree = Some(WorktreeArg::Flag(true));
            }
        }
        // The host's worker budget: what fits starts now, the rest waits in the host queue and starts by itself.
        ptc::writing(self)?;
        let mut admissions = self.admit_opens(caller, &items);
        let starting: Vec<_> = items
            .iter()
            .zip(&mut admissions)
            .filter_map(|(item, admission)| match admission {
                Admission::Now { slot } => Some((item, slot.take())),
                Admission::Queued(_) => None,
            })
            .collect();
        let mut opened = if starting.is_empty() {
            Vec::new()
        } else {
            self.open_many(caller, tabs, starting, show.as_deref())
                .await?
        }
        .into_iter();
        let mut results: Vec<OpenResult> = admissions
            .into_iter()
            .map(|admission| match admission {
                Admission::Now { .. } => opened.next().unwrap_or_default(),
                Admission::Queued(line) => OpenResult {
                    queued: Some(line),
                    ..OpenResult::default()
                },
            })
            .collect();
        for (item, result) in items.iter().zip(&mut results) {
            self.link_result(caller, item.item.as_deref(), result)
                .inspect_err(|_| result.emit(true))?;
            result.emit(false);
        }
        let text = Self::open_text(&results);
        if results.iter().all(|result| {
            result.tab_id.is_empty() && result.held.is_none() && result.queued.is_none()
        }) {
            return fail(text);
        }
        let mut text = match bypass_note {
            Some(note) => format!("{text}\n{note}"),
            None => text,
        };
        if bot.is_some() {
            text.push_str(&self.parallel_hint(caller, None));
        }
        Ok(text)
    }

    /// `#ensureStarted`: a tab that has no omp yet is started and waited for; a stopped one is the user's to restart.
    pub(in crate::agentctl::service) async fn ensure_started(
        &self,
        target: &ControlTab,
        caller_tab_id: &str,
    ) -> R<()> {
        if target.status.is_up() {
            return Ok(());
        }
        use crate::agentctl::service::types::TabStatus;
        if matches!(target.status, TabStatus::Error | TabStatus::Exited) {
            let why = target
                .failure
                .as_deref()
                .filter(|failure| !crate::agentctl::service::js::trim(failure).is_empty())
                .map_or_else(String::new, |failure| {
                    format!(": {}", one_line(failure, 300))
                });
            return fail(format!(
                "{} is stopped ({}{why}); the user has to restart it.",
                label(target),
                target.status.as_str()
            ));
        }
        if target.status == TabStatus::Asleep {
            self.host.start(&target.tab_id);
        }
        self.when_ready(&target.tab_id, caller_tab_id, None).await
    }
}

impl OpenCommand<'_> {
    async fn setup(&mut self, what: &str, command: &Value) -> R<()> {
        let answer = self.send(command.clone()).await?;
        let result = response_data(&answer, what)?;
        if command["managed"] == true && result["itemFence"] != 1 {
            return fail("The worker bridge does not support item fencing.");
        }
        Ok(())
    }

    /// Why the child can answer nothing any more, or None while it lives.
    fn ended(&self) -> Option<String> {
        use crate::agentctl::service::types::TabStatus;
        let tab = self
            .control
            .host
            .state()
            .tabs(self.caller_tab_id)
            .and_then(|tabs| tabs.into_iter().find(|entry| entry.tab_id == self.tab_id));
        let Some(tab) = tab else {
            return Some("The new session's tab closed before it was set up.".to_owned());
        };
        (tab.status == TabStatus::Exited || (tab.status == TabStatus::Error && !tab.session_held))
            .then(|| start_failure(&tab))
    }

    /// The command's answer, however long the child takes; a child that ended answers with why.
    async fn answer_of(&self, command: &Value) -> R<RpcResponse> {
        let answer = self
            .control
            .host
            .command(self.tab_id, command, Deadline::None);
        tokio::pin!(answer);
        loop {
            // The answer first: main's answers and snapshots reach the core in the order main saw them, so an answer
            // main had before the tab's status changed wins the race, as the TypeScript's `Promise.race` gave it.
            tokio::select! {
                biased;
                settled = &mut answer => {
                    return match settled {
                        Ok(response) => Ok(response),
                        // An omp that died answers nothing more: its tab's status says so.
                        Err(error) => match self.ended() {
                            Some(why) => Ok(RpcResponse::refused(why)),
                            None => Err(error),
                        },
                    };
                }
                () = self.control.host.next_change(self.control.tuning.poll_ms) => {
                    if let Some(why) = self.ended() {
                        // The TypeScript sent the command and only then began to wait: a status main set while it took
                        // the command (a refusal says the tab is not ready, the tab reads `error` at that moment) was
                        // no change to it. Main writes its answers and snapshots in the order it settles them, so one
                        // round trip shows whether main had already answered: then the answer counts, as it did.
                        let _ = self.control.host.fresh().await;
                        tokio::select! {
                            biased;
                            settled = &mut answer => {
                                if let Ok(response) = settled {
                                    return Ok(response);
                                }
                            }
                            () = std::future::ready(()) => {}
                        }
                        return Ok(RpcResponse::refused(why));
                    }
                }
            }
        }
    }

    /// One command of the open, sent again while the child is briefly not ready.
    pub async fn send(&mut self, command: Value) -> R<RpcResponse> {
        let tuning = &self.control.tuning;
        loop {
            ptc::check_write(self.control)?;
            let response = self.answer_of(&command).await?;
            if response.success {
                return Ok(response);
            }
            let said = response
                .error
                .clone()
                .unwrap_or_else(|| "No answer".to_owned());
            let because = |why: Option<String>| match why {
                Some(why) if !why.is_empty() && why != said => {
                    RpcResponse::refused(format!("{said}. {why}"))
                }
                _ => response.clone(),
            };
            if !matches!(
                response.code.as_deref(),
                Some("sidecar_not_ready" | "sidecar_not_connected")
            ) {
                return Ok(because(self.ended()));
            }
            let until = *self.until.get_or_insert_with(|| {
                Instant::now() + Duration::from_millis(tuning.open_ready_retry_ms)
            });
            if Instant::now() >= until {
                return Ok(because(self.ended()));
            }
            let left = until.saturating_duration_since(Instant::now());
            self.control
                .host
                .next_change(left.as_millis().min(u128::from(tuning.open_ready_pause_ms)) as u64)
                .await;
            if let Err(error) = self
                .control
                .when_ready(self.tab_id, self.caller_tab_id, Some(until))
                .await
            {
                return Ok(because(error.is_tool().then(|| error.message())));
            }
        }
    }
}

/// The open tab of this app that holds an item's worker, if one does.
fn holder_tab<'a>(state: &'a HostState, work: &ItemWork) -> Option<&'a ControlTab> {
    let mut tabs = state.tabs.iter().filter(|_| !work.released);
    tabs.find(|tab| {
        tab.device == work.device
            && !tab.viewing
            && match &work.session {
                Some(session) => tab.session_path.as_ref() == Some(session),
                None => work.accepted_tab.as_ref().is_some_and(|accepted| {
                    tab.tab_id == *accepted || tab.former_ids.contains(accepted)
                }),
            }
    })
}

/// An item's receipt (`ItemWork::receipt`) naming the tab that holds its worker.
fn held_receipt(state: &HostState, work: &ItemWork, id: &str) -> String {
    work.receipt_open_as(id, holder_tab(state, work).map(|tab| tab.tab_id.as_str()))
}

/// For selections resolved by the running child, preserve the catalog's account.
/// A fresh local provider/id already bound at launch skips this command.
fn set_model_command(model: &ModelInfo) -> Value {
    let mut command =
        json!({ "type": "set_model", "provider": model.provider, "modelId": model.id });
    if let Some(account) = model.account_id.as_deref().filter(|id| !id.is_empty()) {
        command["accountId"] = account.into();
    }
    command
}

fn orchestration_role(model: &str) -> Option<&'static str> {
    crate::accounts::OrchestrationConfig::ROLES
        .into_iter()
        .map(|(role, _)| role)
        .find(|role| role.eq_ignore_ascii_case(model))
}

/// What kind of work a brief asks for, as a soft hint for the role pool's model pick (`WorkerRoute.nature`, main's
/// `worker-distribution.ts`): `complex` for core, architecture, Rust, refactors, concurrency and root causes, `light`
/// for UI, copy, docs and lookups; none when neither side has more cues. English cues match whole words (a stem of five
/// letters or more also its longer forms), Korean ones anywhere.
fn task_nature(message: &str) -> Option<&'static str> {
    const COMPLEX_EN: &[&str] = &[
        "rust",
        "refactor",
        "architecture",
        "architectural",
        "core",
        "concurrency",
        "race",
        "deadlock",
        "migration",
        "migrate",
        "algorithm",
        "performance",
        "native",
        "crate",
        "protocol",
        "security",
        "invariant",
        "redesign",
        "rewrite",
    ];
    const COMPLEX_KO: &[&str] = &[
        "리팩토링",
        "리팩터",
        "아키텍처",
        "코어",
        "동시성",
        "교착",
        "마이그레이션",
        "알고리즘",
        "성능",
        "프로토콜",
        "보안",
        "근본",
        "재설계",
        "설계",
    ];
    const LIGHT_EN: &[&str] = &[
        "ui",
        "css",
        "style",
        "styling",
        "copy",
        "wording",
        "typo",
        "docs",
        "readme",
        "translate",
        "translation",
        "lookup",
        "look",
        "find",
        "search",
        "rename",
        "label",
        "icon",
        "color",
        "colour",
        "button",
        "tooltip",
        "summary",
        "summarize",
        "list",
    ];
    const LIGHT_KO: &[&str] = &[
        "문구",
        "오타",
        "문서",
        "번역",
        "조회",
        "검색",
        "레이블",
        "라벨",
        "아이콘",
        "색상",
        "버튼",
        "스타일",
        "툴팁",
        "요약",
        "화면",
    ];
    let lower = message.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    let english = |terms: &[&str]| {
        terms
            .iter()
            .filter(|term| {
                words
                    .iter()
                    .any(|word| word == *term || (term.len() >= 5 && word.starts_with(*term)))
            })
            .count()
    };
    let korean = |terms: &[&str]| terms.iter().filter(|term| lower.contains(*term)).count();
    let complex = english(COMPLEX_EN) + korean(COMPLEX_KO);
    let light = english(LIGHT_EN) + korean(LIGHT_KO);
    match complex.cmp(&light) {
        std::cmp::Ordering::Greater => Some("complex"),
        std::cmp::Ordering::Less => Some("light"),
        std::cmp::Ordering::Equal => None,
    }
}

#[cfg(test)]
mod task_nature_tests {
    use super::task_nature;

    #[test]
    fn a_brief_reads_as_complex_light_or_neither() {
        assert_eq!(
            task_nature("Refactor the Rust core's concurrency in sessions/open.rs"),
            Some("complex")
        );
        assert_eq!(
            task_nature("코어 아키텍처를 리팩토링해주세요"),
            Some("complex")
        );
        assert_eq!(
            task_nature("Fix the typo in the button label CSS"),
            Some("light")
        );
        assert_eq!(
            task_nature("설정 화면 버튼 문구를 바꿔주세요"),
            Some("light")
        );
        assert_eq!(task_nature("Hello there"), None);
        // Whole words only: "build" holds no "ui", "guide" none either.
        assert_eq!(task_nature("build the guide"), None);
    }
}

/// Whether Settings › Orchestration gives the worker role a model pool (its model or an alternate); an empty one
/// ("follow the current chat model") runs on the caller's selection.
fn has_worker_pool(config: &crate::accounts::OrchestrationConfig) -> bool {
    config.role_models("worker").next().is_some()
}

/// Whether Settings › Orchestration gives any role a model pool.
fn has_role_pool(config: &crate::accounts::OrchestrationConfig) -> bool {
    config.worker.is_some()
        || config.review.is_some()
        || config.design.is_some()
        || config.image.is_some()
        || config.fast_helper.is_some()
        || config
            .role_alternates
            .values()
            .any(|alternates| !alternates.is_empty())
}

/// The note a new session's open gets when its `model` is a `provider/id` the caller wrote itself while Settings ›
/// Orchestration has a pool set: the open still runs on that model (the owner may have asked for it), but says how it
/// skipped the pool. Roles, an empty or missing `model`, and a computer with no pool get none.
fn pool_bypass_note(
    model: Option<&str>,
    config: &crate::accounts::OrchestrationConfig,
) -> Option<String> {
    let model = model.map(str::trim).filter(|model| !model.is_empty())?;
    if orchestration_role(model).is_some() || !model.contains('/') || !has_role_pool(config) {
        return None;
    }
    Some(format!(
        "Explicit model `{model}` bypassed the Settings › Orchestration pool. Use it only if the owner requested it. \
         Omit `model` for `worker`, including all analysis and investigation. Use `review` for code review, \
         `design` for UI/UX, `image` for images and `fastHelper` only for simple status lookups or mechanical checks."
    ))
}

#[cfg(test)]
mod pool_bypass_tests {
    use super::pool_bypass_note;
    use crate::accounts::{AccountModelRef, OrchestrationConfig};

    fn pooled() -> OrchestrationConfig {
        let reference: AccountModelRef = serde_json::from_value(serde_json::json!({
            "accountId": "acc",
            "modelId": "anthropic/claude-sonnet-5-5"
        }))
        .unwrap();
        OrchestrationConfig {
            worker: Some(reference),
            ..OrchestrationConfig::default()
        }
    }

    #[test]
    fn roles_and_a_left_out_model_get_no_note() {
        let config = pooled();
        assert_eq!(pool_bypass_note(None, &config), None);
        assert_eq!(pool_bypass_note(Some(""), &config), None);
        for role in [
            "worker",
            "review",
            "design",
            "fastHelper",
            "FastHelper",
            "image",
        ] {
            assert_eq!(pool_bypass_note(Some(role), &config), None, "{role}");
        }
    }

    #[test]
    fn a_provider_id_with_a_pool_set_gets_the_note() {
        let note = pool_bypass_note(Some("google/gemini-4-neon"), &pooled()).unwrap();
        assert!(note.contains("`google/gemini-4-neon`"), "{note}");
        assert!(note.contains("Settings › Orchestration"), "{note}");
        for rule in [
            "`worker`, including all analysis and investigation",
            "`review` for code review",
            "`design` for UI/UX",
            "`fastHelper` only for simple status lookups or mechanical checks",
        ] {
            assert!(note.contains(rule), "{note}");
        }
    }

    #[test]
    fn an_alternate_only_pool_counts() {
        let mut config = OrchestrationConfig::default();
        config
            .role_alternates
            .insert("review".to_owned(), pooled().worker.into_iter().collect());
        assert!(pool_bypass_note(Some("anthropic/claude-fable-5-2"), &config).is_some());
    }

    #[test]
    fn no_pool_set_gets_no_note() {
        let config = OrchestrationConfig::default();
        assert_eq!(
            pool_bypass_note(Some("anthropic/claude-fable-5-2"), &config),
            None
        );
    }
}

/// Whether an open asks for a look at an item's work instead of doing it: a review, or a one-off check.
pub(super) fn follows_up(one: &OpenOne) -> bool {
    one.throwaway == Some(true)
        || one.model.as_deref().and_then(orchestration_role) == Some("review")
}

/// Scheduling hint only. A shared code checkout also uses worktree:false.
/// Resolve links before checking the folder, outside the queue lock.
pub(super) fn system_task(one: &OpenOne) -> bool {
    one.memory_relief == Some(true)
        && one.device.as_deref().is_none_or(local_device)
        && one.reopen.is_none()
        && one.restore != Some(true)
        && one.item.is_some()
        && (matches!(one.worktree, Some(WorktreeArg::Flag(false)))
            || (one.worktree.is_none() && one.throwaway == Some(true)))
        && one.folder.as_deref().map(Path::new).is_some_and(|folder| {
            folder.is_absolute()
                && folder
                    .canonicalize()
                    .is_ok_and(|path| path.is_dir() && dot_git(&path).is_none())
        })
}

/// The `.git` of the checkout that holds `folder`: a folder in a main one, a file in a linked worktree.
fn dot_git(folder: &Path) -> Option<PathBuf> {
    folder
        .ancestors()
        .map(|dir| dir.join(".git"))
        .find(|dot| std::fs::symlink_metadata(dot).is_ok())
}

/// Whether `folder` is `root` or lies inside it by their spelling alone, `..` taken: both are another computer's.
fn spelled_inside(folder: &str, root: &str) -> bool {
    use crate::fs::path::resolve;
    let (folder, root, cut) = match windows_session_path(root) {
        // A spelling with a step up in it has no Windows key, so it is not inside.
        Some(root) => match windows_session_path(folder) {
            Some(folder) => (folder.to_lowercase(), root.to_lowercase(), '\\'),
            None => return false,
        },
        None if folder.starts_with('/') && root.starts_with('/') => {
            (resolve(false, folder, "/"), resolve(false, root, "/"), '/')
        }
        None => return false,
    };
    folder == root
        || folder
            .strip_prefix(root.trim_end_matches(cut))
            .is_some_and(|rest| rest.starts_with(cut))
}

/// Whether `folder` is in another checkout of the repository `checkout` belongs to.
fn other_checkout(folder: &Path, checkout: &Path) -> bool {
    /// Git's common folder: a linked worktree's `.git` names `<common>/worktrees/<name>`.
    fn common(dot: &Path) -> Option<PathBuf> {
        let Ok(link) = std::fs::read_to_string(dot) else {
            return dot.canonicalize().ok();
        };
        let admin = dot.parent()?.join(link.strip_prefix("gitdir:")?.trim());
        let trees = admin.parent()?;
        (trees.file_name()? == "worktrees").then(|| trees.parent()?.canonicalize().ok())?
    }
    dot_git(folder)
        .zip(dot_git(checkout))
        .is_some_and(|(named, held)| {
            named.canonicalize().ok() != held.canonicalize().ok()
                && common(&named).is_some_and(|repository| common(&held) == Some(repository))
        })
}

/// Whether a bot's open of `one` (from a chat in `bot_folder`) gets a worktree of its own (Orca's `bot-preamble.ts:74`,
/// `--worktree new-child`): a fresh session on this computer whose folder is a project in a git checkout (it or a
/// folder above it holds `.git`), unless the bot said `worktree` itself.
fn bot_worktree(bot_folder: &str, one: &OpenOne) -> bool {
    one.worktree.is_none()
        && one.reopen.is_none()
        && one.device.is_none()
        && one
            .folder
            .as_deref()
            .is_some_and(|folder| folder != bot_folder && dot_git(Path::new(folder)).is_some())
}

#[cfg(test)]
mod bot_worktree_tests {
    use super::{bot_worktree, spelled_inside};
    use crate::agentctl::service::types::{OpenOne, WorktreeArg};

    #[test]
    fn a_worker_open_cannot_supply_or_export_the_server_captured_group() {
        let origin = serde_json::json!({"bot":"a","room":"team","seq":7});
        let mut open: OpenOne = serde_json::from_value(serde_json::json!({
            "group_origin":origin, "groupOrigin":origin
        }))
        .unwrap();
        assert!(open.group_origin.is_none());
        open.group_origin = Some(serde_json::from_value(origin).unwrap());
        assert_eq!(serde_json::json!(open), serde_json::json!({}));
    }

    #[test]
    fn another_computer_s_folder_is_inside_a_checkout_by_its_spelling_alone() {
        for (folder, root, inside) in [
            ("/w/7", "/w/7", true),
            ("/w/7/", "/w/7", true),
            ("/w/7/native/../docs", "/w/7/", true),
            ("/w/70", "/w/7", false),
            ("/w/7/../70", "/w/7", false),
            ("w/7/native", "/w/7", false),
            ("native", "/w/7", false),
            ("/w/7/a", "/", true),
            (r"c:/W/7/native", r"C:\w\7", true),
            (r"C:\w\70", r"C:\w\7", false),
            (r"C:\w\7\..\70", r"C:\w\7", false),
            (r"D:\w\7\native", r"C:\w\7", false),
            (r"\\nas\w\7\native", r"\\NAS\w\7", true),
            (r"\\nas\w\70", r"\\nas\w\7", false),
            (r"/w/7", r"C:\w\7", false),
            (r"C:\w\7", r"/w/7", false),
        ] {
            assert_eq!(spelled_inside(folder, root), inside, "{folder} in {root}");
        }
    }

    #[test]
    fn a_bots_code_work_in_a_git_project_opens_in_a_worktree_unless_it_says_otherwise() {
        let root = std::env::temp_dir().join(format!("bot-worktree-{}", std::process::id()));
        let project = root.join("repo");
        std::fs::create_dir_all(project.join(".git")).unwrap();
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::create_dir_all(root.join("plain")).unwrap();
        let open = |folder: &std::path::Path| OpenOne {
            folder: Some(folder.to_string_lossy().into_owned()),
            ..OpenOne::default()
        };
        assert!(bot_worktree("/bots/ada", &open(&project)));
        assert!(bot_worktree("/bots/ada", &open(&project.join("src"))));
        assert!(!bot_worktree("/bots/ada", &open(&root.join("plain"))));
        assert!(!bot_worktree("/bots/ada", &OpenOne::default()));
        let said = OpenOne {
            worktree: Some(WorktreeArg::Flag(false)),
            ..open(&project)
        };
        assert!(!bot_worktree("/bots/ada", &said));
        let _ = std::fs::remove_dir_all(&root);
    }
}
