//! A transfer can interrupt only the exact managed assignment the owner saw.
//! The old session and checkout stay on their host. Its authority never travels.
use super::super::{
    bots::worker_tab,
    items::{item_store_error, running_worker, waits_for, work_tab},
};
use super::{AgentControl, Fail, Plan, R, busy, fail};
use crate::agentctl::{
    journal::items::{
        ItemLink, ItemMailState, ItemRecord, ItemStage, ItemWait, ItemWork, Items,
        ownership::FROZEN,
    },
    rules::mail::{Mail, MailKind},
    service::{
        host::{Deadline, HostState, for_session},
        sessions::{TabClose, queue::item_starts},
        types::{ControlTab, FileEdits, TabStatus},
    },
};
use crate::aimemory::value::iso;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeSet;

#[cfg(test)]
mod tests;

const WAIT: &str = "Paused for group transfer";

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Worker {
    pub(super) item: String,
    pub(super) bot: String,
    number: u32,
    generation: u64,
    version: u32,
    device: Option<String>,
    review: bool,
    on_target: bool,
    fingerprint: String,
}

impl Worker {
    fn new(
        item: &ItemRecord,
        work: &ItemWork,
        tab: &ControlTab,
        on_target: bool,
        dispatch: Option<String>,
    ) -> Self {
        // Private paths, runtime handles and launch keys are not preview fields.
        let binding = json!([
            work,
            tab.tab_id,
            tab.session_generation,
            tab.process_tag,
            tab.busy_since,
            dispatch,
            tab.close_turn,
            tab.worktree,
            item
        ]);
        Self {
            item: item.id.clone(),
            bot: item.bot.clone(),
            number: item.number,
            generation: work.generation,
            version: item.version,
            device: work.device.clone(),
            review: work.review,
            on_target,
            fingerprint: crate::sha256_hex(binding.to_string().as_bytes()),
        }
    }

    fn marker(&self, token: &str) -> String {
        crate::sha256_hex(json!([token, self]).to_string().as_bytes())
    }

    fn changed(&self) -> Fail {
        Fail::other(format!(
            "Item #{} or its worker changed. Preview the group again.",
            self.number
        ))
    }

    fn pause(&self, item: &mut ItemRecord, token: &str, now: f64) {
        let session = item
            .work
            .as_ref()
            .and_then(|w| w.session.clone())
            .expect("bound assignment");
        // Older managed links rely on the assignment to infer their host.
        // Make it explicit before export drops that authority.
        if let Some(link) = item.links.iter_mut().find(|link| {
            link.kind == "session"
                && link.target == session
                && (link.device.is_none() || link.device == self.device)
        }) {
            link.device.clone_from(&self.device);
        } else {
            item.links.push(ItemLink {
                kind: "session".into(),
                target: session.clone(),
                device: self.device.clone(),
                ..Default::default()
            });
        }
        let at = iso(now.max(0.) as u64);
        let before = item.bot_status().to_owned();
        let event = item.event(&at, "owner", "status", Some("waiting"));
        event.from = Some(before);
        event.note = Some(WAIT.into());
        // Owner request IDs are stripped on export. Keep the transfer-only
        // state on this status event beside the saved session it names.
        event.state = Some(self.marker(token));
        event.link = Some(session);
        item.status = "waiting".into();
        item.stage = None;
        item.wait = Some(ItemWait {
            text: WAIT.into(),
            at: Some(at.clone()),
            until: None,
        });
        item.version += 1;
        item.updated_at = at;
        item.touched = now;
    }

    // A wait label alone is never permission. Import strips every launch receipt
    // and freezes all rows. A rollback must still match the original generation.
    fn paused(&self, item: &ItemRecord, token: &str, incoming: bool) -> bool {
        item.id == self.item
            && item.bot == self.bot
            && item.number == self.number
            && self.version.checked_add(1) == Some(item.version)
            && item.version < u32::MAX
            && item.status == "waiting"
            && item.question.is_none()
            && item.stage.is_none()
            && item
                .wait
                .as_ref()
                .is_some_and(|wait| wait.text == WAIT && wait.until.is_none())
            && item.events.last().is_some_and(|event| {
                event.kind == "status"
                    && event.actor == "owner"
                    && event.text.as_deref() == Some("waiting")
                    && event.state.as_deref() == Some(self.marker(token).as_str())
                    && event.link.is_some()
                    && if incoming {
                        item.work.is_none() && item.snoozed_until.as_deref() == Some(FROZEN)
                    } else {
                        item.snoozed_until.is_none()
                            && item.work.as_ref().is_some_and(|work| {
                                work.generation == self.generation
                                    && work.device == self.device
                                    && work.session == event.link
                            })
                    }
            })
    }

    fn resume(&self, item: &mut ItemRecord, token: &str, source: Option<&str>, now: f64) -> Mail {
        let event = item.events.last().expect("verified transfer pause");
        let mut device = self.device.clone();
        if let Some(peer) = source {
            device = if self.on_target {
                None
            } else {
                device.or_else(|| Some(peer.into()))
            };
            for link in &mut item.links {
                if link.kind == "session"
                    && link.device == self.device
                    && Some(&link.target) == event.link.as_ref()
                {
                    link.device.clone_from(&device);
                }
            }
            item.snoozed_until = None;
        }
        item.stage = match event.from.as_deref() {
            Some("review") => Some(ItemStage::Review),
            Some("merge") => Some(ItemStage::Merge),
            _ => None,
        };
        item.status = "working".into();
        item.wait = None;
        let at = iso(now.max(0.) as u64);
        let status = item.bot_status().to_owned();
        let handoff = item
            .work
            .as_ref()
            .filter(|w| w.released)
            .map(handoff_marker);
        let status_event = item.event(&at, "owner", "status", Some(&status));
        status_event.state = handoff;
        status_event.from = Some("waiting".into());
        status_event.note = Some("Resume after group transfer".into());
        item.version += 1;
        item.updated_at = at;
        item.touched = now;
        let role = if self.review { "reviewer" } else { "worker" };
        let host = device.as_deref().unwrap_or("this computer");
        let text = format!(
            "Group transfer interrupted the {role} for item #{} (generation {}) on {host}. The saved session and checkout remain there.",
            item.number, self.generation
        );
        let mut mail = Mail::new(
            &format!("transfer-{}", self.marker(token)),
            "momo",
            "Momo",
            "",
            MailKind::Blocked,
            &text,
            now,
        );
        mail.group_origin = item.group_origin().cloned();
        mail.instruction = Some("Recheck the item before continuing. If still working and not paused, inspect the linked saved session and existing checkout on its host. Continue this assignment now with the same role, scope and permissions. Reuse its checkout and preserve edits and commits. Never duplicate a running worker or undo a later owner decision. If access or identity is uncertain, leave the work waiting and report the blocker.".into());
        mail
    }
}

// A source-side rollback has already durably handed the released work to
// Home. A later assignment must never inherit this exemption from recovery.
fn handoff_marker(work: &ItemWork) -> String {
    crate::sha256_hex(
        json!([
            "transfer-return",
            work.generation,
            work.effect_key,
            work.session
        ])
        .to_string()
        .as_bytes(),
    )
}

impl ItemRecord {
    pub(in crate::agentctl::service::work) fn transfer_handoff(&self, work: &ItemWork) -> bool {
        let marker = handoff_marker(work);
        self.events.iter().rev().any(|event| {
            event.kind == "status"
                && event.actor == "owner"
                && event.state.as_ref() == Some(&marker)
        })
    }
}

fn safe_tab(tab: &ControlTab) -> bool {
    tab.agent_worker
        && !tab.hidden
        && !tab.user_touched
        && !tab.looked
        && !tab.drafting
        && !tab.viewing
        && !tab.recovering()
        && !tab.setup_pending
        && tab.asks.is_empty()
        && !tab.reconnecting
        && !tab.session_moved
        && !tab.session_held
        && matches!(tab.web_edits, None | Some(FileEdits::Clean))
}

impl AgentControl {
    fn transfer_tab<'a>(
        &self,
        state: &'a HostState,
        items: &Items,
        item: &ItemRecord,
        work: &ItemWork,
    ) -> Option<&'a ControlTab> {
        let tab = work_tab(state, work)?;
        let path = work.session.as_deref()?;
        let accepted = work.accepted_tab.as_deref()?;
        (work.authorized()
            && item.status == "working"
            && item.question.is_none()
            && item.wait.is_none()
            && item.snoozed_until.is_none()
            && item.version <= u32::MAX - 2
            && !item.uncollected_result()
            && waits_for(items, item).is_none()
            && !items.other_worker_user(item, &[])
            && !item_starts(self).contains_key(&item.id)
            && !item
                .mail
                .values()
                .any(|m| matches!(m.state, ItemMailState::Pending(_)))
            && !path.is_empty()
            && !crate::agent::journal::is_pending_native_id(path)
            && tab.tab_id == accepted
            && tab.session_path == work.session
            && running_worker(state, tab)
            && safe_tab(tab)
            && !self.mailbox.awaiting_receipt(&tab.tab_id)
            && !state.parent_of(&tab.tab_id).is_some_and(|p| {
                self.mailbox
                    .state(&tab.tab_id, p)
                    .is_some_and(|s| s.waiting)
            })
            && !state
                .tabs
                .iter()
                .any(|t| state.parent_of(&t.tab_id) == Some(accepted))
            && work
                .device
                .as_deref()
                .is_none_or(|d| state.summaries_known(Some(d)))
            && work
                .process_tag
                .as_ref()
                .is_none_or(|tag| tab.process_tag.as_ref() == Some(tag)))
        .then_some(tab)
    }

    pub(super) fn transfer_workers(&self, plan: &Plan) -> R<Vec<Worker>> {
        let state = self.host.state();
        let bots = self.bots();
        let items = self.items();
        let mut workers = Vec::new();
        let mut tabs = BTreeSet::new();
        for (item, work) in items
            .held_workers()
            .filter(|(i, _)| plan.move_bots.contains(&i.bot))
        {
            let Some(tab) = self
                .transfer_tab(&state, &items, item, work)
                .filter(|t| tabs.insert(t.tab_id.clone()))
                .filter(|_| {
                    bots.all().iter().any(|b| {
                        b.id == item.bot && !b.paused && b.moving.is_none() && b.home.is_some()
                    })
                })
            else {
                return fail(format!(
                    "Item #{} generation {} has a worker that cannot be safely interrupted. Check its host, pending requests and pause state.",
                    item.number, work.generation
                ));
            };
            workers.push(Worker::new(
                item,
                work,
                tab,
                work.device.as_ref() == Some(&plan.target),
                self.mailbox.current(&tab.tab_id),
            ));
        }
        for bot in bots.all().iter().filter(|b| plan.move_bots.contains(&b.id)) {
            if bot
                .workers
                .iter()
                .filter_map(|w| worker_tab(w, &state.tabs))
                .any(|t| {
                    !tabs.contains(&t.tab_id)
                        && (t.busy
                            || t.recovering()
                            || t.worker_startup().is_some()
                            || !t.asks.is_empty())
                })
            {
                return fail(format!(
                    "{} has another worker with no exclusive assignment. Finish that turn first.",
                    bot.name
                ));
            }
        }
        workers.sort_by(|a, b| a.item.cmp(&b.item));
        Ok(workers)
    }

    pub(super) async fn pause_transfer_workers(&self, workers: &[Worker], token: &str) -> R<()> {
        for worker in workers {
            let tab = {
                let _guard = self.bot_moves.try_write().map_err(|_| busy())?;
                let state = self.host.state();
                let bots = self.bots();
                let mut items = self.items();
                let changed = || worker.changed();
                let item = items.get(&worker.item).ok_or_else(changed)?;
                let work = item.work.as_ref().ok_or_else(changed)?;
                let tab = self
                    .transfer_tab(&state, &items, item, work)
                    .ok_or_else(changed)?;
                if Worker::new(
                    item,
                    work,
                    tab,
                    worker.on_target,
                    self.mailbox.current(&tab.tab_id),
                ) != *worker
                    || !bots.all().iter().any(|b| {
                        b.id == worker.bot && !b.paused && b.moving.is_none() && b.home.is_some()
                    })
                {
                    return Err(changed());
                }
                let mut row = item.clone();
                worker.pause(&mut row, token, self.now());
                items
                    .commit_owner_scoped(vec![row], None, None, &[], &[], &[])
                    .map_err(item_store_error)?;
                tab.clone()
            };
            let _mark = self
                .mark_closing(&tab.tab_id)
                .ok_or_else(|| worker.changed())?;
            for_session(tab.pin(), async {
                let response = self
                    .host
                    .command(
                        &tab.tab_id,
                        &json!({"type":"abort","origin":{"surface":"bot-worker-stop"}}),
                        Deadline::Ms(self.tuning.stop_wait_ms),
                    )
                    .await?;
                if !response.success {
                    return fail(format!("Could not pause item #{}.", worker.number));
                }
                let idle = self
                    .host
                    .wait_for(Some(self.tuning.stop_wait_ms), |state| {
                        let Some(current) = state.tabs.iter().find(|t| t.tab_id == tab.tab_id)
                        else {
                            return Some(None);
                        };
                        if !tab.pin().held_by(current) || current.session_path != tab.session_path {
                            return Some(None);
                        }
                        (!current.busy && current.status == TabStatus::Ready && !current.settling)
                            .then(|| Some(current.clone()))
                    })
                    .await
                    .flatten()
                    .filter(safe_tab)
                    .filter(|idle| {
                        idle.last_run
                            .as_ref()
                            .is_some_and(|r| r.stop_reason == "aborted")
                    })
                    .ok_or_else(|| worker.changed())?;
                if !self
                    .items()
                    .get(&worker.item)
                    .is_some_and(|i| worker.paused(i, token, false))
                {
                    return Err(worker.changed());
                }
                // Same saved-session close as delete:false. No deletion, worktree
                // removal or paired launch rollback belongs on this path.
                let closed = self.close_resting_child(&tab.tab_id, &idle).await?;
                if closed != TabClose::Closed {
                    return fail(format!(
                        "The worker for item #{} is still open.",
                        worker.number
                    ));
                }
                self.remember_closed(&tab, None, "Momo");
                Ok(())
            })
            .await?;
        }
        self.settle_transfer_workers(workers, token).await;
        self.verify_paused_workers(workers, token)
    }

    // A failed stop can follow successful closes. Reconcile those exact
    // holds on rollback too, including after a restart during the pause.
    pub(super) async fn rollback_transfer_workers(&self, workers: &[Worker], token: &str) -> R<()> {
        self.settle_transfer_workers(workers, token).await;
        self.resume_transfer_workers(workers, token, None)
    }

    async fn settle_transfer_workers(&self, workers: &[Worker], token: &str) {
        if !workers.is_empty() {
            let moving = workers.iter().map(|w| w.bot.clone()).collect();
            self.reconcile_worker_exits(Some(&moving)).await;
            self.reconcile_remote_workers(None, Some(&moving));
            if workers.iter().any(|w| w.device.is_some()) {
                // A paired close can precede the host's updated summary. Only
                // the existing release checks may decide that the lane ended.
                let _ = self
                    .host
                    .wait_for(Some(self.tuning.stop_wait_ms), |_| {
                        self.reconcile_remote_workers(None, Some(&moving));
                        let items = self.items();
                        workers
                            .iter()
                            .all(|w| {
                                w.device.is_none()
                                    || items.get(&w.item).is_none_or(|i| {
                                        !w.paused(i, token, false)
                                            || i.work.as_ref().is_some_and(|work| work.released)
                                    })
                            })
                            .then_some(())
                    })
                    .await;
            }
        }
    }

    pub(super) fn verify_paused_workers(&self, workers: &[Worker], token: &str) -> R<()> {
        let items = self.items();
        for w in workers {
            if !items.get(&w.item).is_some_and(|item| {
                w.paused(item, token, false) && item.work.as_ref().is_some_and(|work| work.released)
            }) {
                return Err(w.changed());
            }
        }
        Ok(())
    }

    pub(super) fn resume_transfer_workers(
        &self,
        workers: &[Worker],
        token: &str,
        incoming: Option<&str>,
    ) -> R<()> {
        if workers.is_empty() {
            return Ok(());
        }
        let bots = self.bots();
        let mut items = self.items();
        let mut rows = vec![];
        let mut mails = vec![];
        for worker in workers {
            // Items::access also hides a board while its attachments cannot
            // publish. Keep the durable receipt pending until we can read it.
            let item = items.get(&worker.item).ok_or_else(|| worker.changed())?;
            if !worker.paused(item, token, incoming.is_some()) || waits_for(&items, item).is_some()
            {
                continue;
            }
            let bot = bots
                .all()
                .iter()
                .find(|b| b.id == worker.bot)
                .ok_or_else(|| worker.changed())?;
            if bot.paused {
                continue;
            }
            let home = bot
                .home
                .clone()
                .filter(|_| bot.moving.is_none())
                .ok_or_else(|| worker.changed())?;
            let mut row = item.clone();
            let mail = worker.resume(&mut row, token, incoming, self.now());
            // If abort was refused, the original turn can still own this
            // assignment. Restore its board state without dispatching a retry.
            let wake = if let Some(work) = item.work.as_ref().filter(|w| !w.released) {
                // Absence by itself cannot prove the old worker stopped. A
                // missing exit receipt must leave the rollback retryable.
                let state = self.host.state();
                let tab = work_tab(&state, work)
                    .filter(|t| t.session_path == work.session && t.status.is_up())
                    .ok_or_else(|| worker.changed())?;
                tab.status == TabStatus::Ready
                    && !tab.busy
                    && safe_tab(tab)
                    && tab
                        .last_run
                        .as_ref()
                        .is_some_and(|r| r.stop_reason == "aborted")
            } else {
                true
            };
            if wake {
                mails.push((home, mail));
            }
            rows.push(row);
        }
        if !rows.is_empty() {
            // A rollback or lost publish reply must neither strand a resumed
            // row without a wake nor deliver a second dispatch for the receipt.
            items
                .commit_owner_scoped(rows, None, None, &mails, &[], &[])
                .map_err(item_store_error)?;
            drop(items);
            drop(bots);
            self.items_changed(true);
        }
        Ok(())
    }
}
