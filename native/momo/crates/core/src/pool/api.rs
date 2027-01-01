//! The pool's public methods: what main's windows, handlers and collaborators ask of it, and the changes they make.

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value, json};

use super::AutoCloseTurn;
use super::rules::{ExtensionApply, OmpRestart};
use super::split::{
    MAX_SPLIT_LEAVES, SplitNode, as_split_layout, read_remembered_splits, read_split_node,
    split_tab_ids,
};
use super::state::{Ctx, Entry, LevelKey, Owner, Pool, R, fault, highest_subagent_level};
use super::windows::FileEditGuard;
use crate::server::Fault;

fn opt(value: Option<String>) -> Value {
    value.map_or(Value::Null, Value::from)
}

/// R11 P2-9: What `setTabBackend` did: a no-op is neither a switch to commit nor a refusal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BackendSwitch {
    Refused,
    Switched,
    Unchanged,
}

impl BackendSwitch {
    /// The hub's answer: `true` switched, `false` refused, `"unchanged"` nothing changed.
    pub(super) fn to_value(self) -> Value {
        match self {
            BackendSwitch::Refused => Value::from(false),
            BackendSwitch::Switched => Value::from(true),
            BackendSwitch::Unchanged => Value::from("unchanged"),
        }
    }
}

/// The enabled account a backend switch binds (`backend_plan`).
pub(super) struct TargetAccount {
    pub(super) account_id: String,
    pub(super) model_id: Option<String>,
    pub(super) sub_provider: Option<String>,
    isolated_env: std::collections::BTreeMap<String, String>,
}

/// What `backend_plan` found a backend switch needs.
pub(super) enum BackendPlan {
    Refused,
    Unchanged,
    Switch {
        accounts_override: Option<std::sync::Arc<crate::accounts::AccountRegistry>>,
        target: Option<TargetAccount>,
    },
}

impl Entry {
    fn tab_facts(&self) -> Value {
        let run = &self.tracking.run;
        let mut facts = Map::new();
        facts.insert(
            "title".into(),
            Value::from(self.title.clone().flatten().unwrap_or_default()),
        );
        let busy = self.busy();
        facts.insert("busy".into(), Value::from(busy));
        if busy && let Some(since) = run.since {
            facts.insert("runningSince".into(), Value::from(since));
        }
        facts.insert(
            "awaitingConnection".into(),
            Value::from(self.awaiting_connection),
        );
        facts.insert(
            "retrying".into(),
            Value::from(self.tracking.retry.is_some()),
        );
        facts.insert(
            "scheduledRetry".into(),
            Value::from(self.scheduled_retry.is_some()),
        );
        if let Some(opener) = &self.opened_by {
            facts.insert("openedBy".into(), Value::from(opener.clone()));
        }
        if run.compacting == Some(true) {
            facts.insert("compacting".into(), Value::from(true));
        }
        Value::Object(facts)
    }

    fn has_draft(&self) -> bool {
        self.drafts.iter().any(|(name, reports)| {
            name == "set_next_prompt_draft" && reports.values().any(|empty| !empty)
        })
    }

    fn former_tab_ids(&self) -> &[String] {
        self.former
            .as_ref()
            .filter(|(file, _)| Some(file) == self.session_file.as_ref())
            .map(|(_, ids)| ids.as_slice())
            .unwrap_or_default()
    }

    pub(super) fn control_fields(&self, row: &mut Value, desktop: bool) -> [(String, Value); 4] {
        // Keep an account-switch replay local to control, separate from relaunch resumption.
        if row["lastRun"]["stopReason"] == "error" && !self.tracking.run.pending_starts.is_empty() {
            row["resuming"] = Value::Bool(true);
        }
        if desktop && !self.checkout_peers.is_empty() {
            row["checkoutPeers"] = json!(self.checkout_peers);
        }
        [
            ("facts".into(), self.tab_facts()),
            ("formerIds".into(), json!(self.former_tab_ids())),
            ("hasDraft".into(), Value::Bool(self.has_draft())),
            ("sessionMoved".into(), Value::Bool(self.touched != 0)),
        ]
    }
}

pub(super) struct ControlWindow {
    pub win: i64,
    pub tabs: Vec<Value>,
    pub asks: Value,
}

impl Pool {
    /// Build only after the last window callback. No entry references span a wait.
    pub(super) fn control_entries(&self) -> HashMap<&str, &Entry> {
        self.entries
            .iter()
            .rev()
            .map(|entry| (entry.tab_id.as_str(), entry))
            .collect()
    }

    /// The desktop needs the kind only for held sessions, without building
    /// and reading back an entire summarySources list.
    pub(super) fn summary_requests(
        &self,
        tab_seq: impl Fn(&str) -> Option<u64>,
    ) -> HashMap<u64, Vec<Value>> {
        let mut asks: HashMap<u64, Vec<Value>> = HashMap::new();
        for (id, owner) in self.request_owners.iter() {
            if self.sign_in_requests.contains(id) || self.answering.contains(id) {
                continue;
            }
            let Some(held) = self.request_bodies.get(id) else {
                continue;
            };
            let (seq, visible_id) = match self.routed.get(id) {
                None => (*owner, id.clone()),
                Some(super::state::Routed::Escalated(chat)) => {
                    let Some(seq) = tab_seq(chat) else {
                        continue;
                    };
                    (seq, format!("{}{id}", super::routes::ESCALATED_PREFIX))
                }
                Some(_) => continue,
            };
            asks.entry(seq).or_default().push(json!({
                "id": visible_id,
                "kind": if held.kinds.approval { "approval" } else { "input" },
                "label": held.label,
                "askedAt": held.asked_at,
            }));
        }

        asks
    }

    pub(super) fn summary_ask_kind(requests: &[Value]) -> &'static str {
        if requests.iter().any(|row| row["kind"] == "approval") {
            "approval"
        } else {
            "input"
        }
    }
}

impl Ctx {
    // ---- reads ------------------------------------------------------------------------------------------------

    pub(super) fn tab_facts(&self, tab: &str) -> Value {
        self.with(|pool| pool.entry(tab).map_or(Value::Null, Entry::tab_facts))
    }

    /// What an automatic update restart must wait for on this computer's tabs.
    pub(super) fn restart_holds(&self) -> Value {
        self.with(|pool| {
            let compacting = pool
                .entries
                .iter()
                .any(|entry| !entry.hosted_view && entry.tracking.run.compacting == Some(true));
            json!({"compacting": compacting})
        })
    }

    /// The tabs whose omp runs a turn on this computer, for the update restart's background-work probe: main keeps
    /// the ones whose sidecar is ready and can answer a bridge request.
    pub(super) async fn running_bridges(&self) -> R<Value> {
        let tabs: Vec<String> = self.with(|pool| {
            pool.entries
                .iter()
                .filter(|entry| {
                    !entry.hosted_view && entry.device.is_none() && entry.tracking.run.running
                })
                .map(|entry| entry.tab_id.clone())
                .collect()
        });
        let facts = self.facts(&tabs).await?;
        let kept: Vec<&String> = tabs
            .iter()
            .filter(|tab| {
                facts[tab.as_str()]["bridge"].as_bool() == Some(true)
                    && facts[tab.as_str()]["status"].as_str() == Some("ready")
            })
            .collect();
        Ok(json!(kept))
    }

    pub(super) fn session_running(&self, path: &str, device: Option<&str>) -> bool {
        self.with(|pool| {
            pool.owner_entry(device, path)
                .is_some_and(Entry::reject_close_busy)
        })
    }

    pub(super) fn is_shared(&self, tab: &str) -> bool {
        self.with(|pool| {
            pool.entry(tab)
                .is_some_and(|entry| !entry.viewers.is_empty())
        })
    }

    pub(super) fn has_draft(&self, tab: &str) -> bool {
        self.with(|pool| pool.entry(tab).is_some_and(Entry::has_draft))
    }

    /// `noteDraft`: a window reports whether its composer draft for the tab is empty. The tab's omp hears "empty" only
    /// once all of them are; the answer is what to send it.
    pub(super) fn note_draft(&self, tab: &str, win: i64, command: &str, empty: bool) -> bool {
        self.with(|pool| {
            let Some(entry) = pool.entry_mut(tab) else {
                return empty;
            };
            let key = command.to_string();
            if !entry.drafts.contains(&key) {
                entry.drafts.insert(key.clone(), Default::default());
            }
            let Some(reports) = entry.drafts.get_mut(&key) else {
                return empty;
            };
            reports.insert(win, empty);
            reports.values().all(|empty| *empty)
        })
    }

    /// `noteSubagentLevel`: the omp holds one level, while every window that shows the tab has its own: it is told the
    /// highest of them.
    pub(super) fn note_subagent_level(&self, tab: &str, key: LevelKey, level: &str) -> String {
        self.with(|pool| {
            let Some(entry) = pool.entry_any_mut(tab) else {
                return level.to_string();
            };
            let levels = entry.subagent_levels.get_or_insert_with(Vec::new);
            match levels.iter_mut().find(|(candidate, _)| *candidate == key) {
                Some((_, slot)) => *slot = level.to_string(),
                None => levels.push((key, level.to_string())),
            }
            highest_subagent_level(levels.iter().map(|(_, level)| level.as_str())).to_string()
        })
    }

    /// A window toggled a composer mode: the other windows that show the tab are told with a `config_update` frame.
    pub(super) fn note_mode_changed(&self, tab: &str, except: Option<i64>) {
        let Some((local, mut wins)) = self.with(|pool| {
            let entry = pool.entry(tab)?;
            Some((
                entry.device.is_none() && !entry.hosted_view,
                entry.full.clone().unwrap_or_default(),
            ))
        }) else {
            return;
        };
        let payload = json!({"type":"config_update","modes":true});
        // Paired computers have their own views, even when no local window is watching.
        if local && self.out.id() == super::DESKTOP {
            super::peer::emit(tab, "configUpdate", &payload);
        }
        wins.retain(|win| Some(*win) != except);
        self.send(
            wins,
            "CONFIG_UPDATE",
            json!({"tabId":tab,"payload":payload}),
        );
    }

    /// A session renamed on disk while its tab holds no live omp: the tab entry, its strip and every window's session
    /// title learn the name now. A tab of another backend has no file to rename: the name is the person's on its handle
    /// and in its layout (`titleSource`), as its lane's own rename keeps it, so its next start shows it. The owner
    /// window's layout is saved here: an approved quit writes none, so a rename followed by ⌘Q was lost.
    pub(super) async fn note_session_name(&self, tab: &str, title: &str) -> R<()> {
        if !crate::agent::journal::usable_session_title(title) {
            return Err(crate::server::Fault::new(
                "invalid_session_title",
                "Invalid session title",
            ));
        }
        let shown = self.with(|pool| {
            let entry = pool.entry_mut(tab)?;
            entry.title = Some(Some(title.to_string()));
            if entry
                .backend
                .is_some_and(|backend| backend != crate::agent::BackendId::Omp)
            {
                let source = crate::sidecar::stamp_typed_title(title, entry.resume_handle.as_mut());
                entry.title_source = Some(source.to_owned());
            }
            Some((entry.win_id, entry.full.clone().unwrap_or_default()))
        });
        let Some((owner, wins)) = shown else {
            return Ok(());
        };
        self.forward_status(tab).await?;
        for win in wins {
            self.send(
                vec![win],
                "SESSION_INFO_UPDATE",
                json!({"tabId": tab, "payload": {"type": "session_info_update", "title": title}}),
            );
        }
        self.notify_window_tabs_changed(owner).await
    }

    /// What a switch of `tab` (shown in `win`) to `backend` needs, read before anything is reserved: `Refused` when the
    /// tab is not shown there, `Unchanged` when it already runs `backend` (on a still-valid account while accounts are
    /// configured), else the account to bind (none without accounts). A turn or switch in flight is a `busy` fault;
    /// no enabled account for `backend` is `no_account_for_backend`.
    ///
    /// R8 P1-2 & R9 P1-4: the target enabled account is resolved and validated BEFORE reserving or disposing the
    /// existing lane. On same-backend calls while accounts are active, the bound account must STILL be registered,
    /// enabled and of `backend` for the no-op short-circuit.
    pub(super) fn backend_plan(
        &self,
        win: i64,
        tab: &str,
        backend: crate::agent::BackendId,
    ) -> R<BackendPlan> {
        let precheck = self.with(|pool| {
            let entry = pool.entry(tab)?;
            if !entry.shown_in(win) {
                return None;
            }
            if entry.busy() || entry.switching_backend {
                return Some(Err(super::state::fault(
                    "busy",
                    "Cannot switch backend while a turn or switch is actively running.",
                )));
            }
            let current = entry.backend.unwrap_or(crate::agent::BackendId::Omp);
            let accounts_active =
                pool.accounts_override.is_some() || crate::accounts::is_profile_configured();
            if current == backend && !accounts_active {
                return Some(Ok(None));
            }
            Some(Ok(Some((
                pool.accounts_override.clone(),
                current,
                entry.account_id.clone(),
            ))))
        });
        let Some(precheck) = precheck else {
            return Ok(BackendPlan::Refused);
        };
        let Some((accounts_override, precheck_backend, prev_account_id)) = precheck? else {
            return Ok(BackendPlan::Unchanged);
        };
        if accounts_override.is_none() && !crate::accounts::is_profile_configured() {
            return Ok(BackendPlan::Switch {
                accounts_override,
                target: None,
            });
        }
        let reg = accounts_override
            .clone()
            .unwrap_or_else(crate::accounts::shared_registry);
        let list = reg
            .list()
            .map_err(|err| super::state::fault("corrupt_accounts_store", err))?;
        if precheck_backend == backend
            && let Some(prev_id) = prev_account_id.as_deref()
            && list
                .accounts
                .iter()
                .any(|a| a.id == prev_id && a.enabled && a.backend == backend)
            && reg.resolve_session(prev_id).is_ok()
        {
            return Ok(BackendPlan::Unchanged);
        }
        // Prefer the currently bound account if it already belongs to `backend` and is enabled, otherwise pick an
        // enabled Ready account for `backend` (falling back to any enabled account for `backend`).
        let chosen = prev_account_id
            .as_deref()
            .and_then(|id| {
                list.accounts
                    .iter()
                    .find(|a| a.id == id && a.enabled && a.backend == backend)
            })
            .or_else(|| {
                list.accounts.iter().find(|a| {
                    a.enabled
                        && a.backend == backend
                        && matches!(a.status, crate::accounts::AccountStatus::Ready)
                })
            })
            .or_else(|| {
                list.accounts
                    .iter()
                    .find(|a| a.enabled && a.backend == backend)
            })
            .ok_or_else(|| {
                super::state::fault(
                    "no_account_for_backend",
                    format!("No enabled registered account exists for backend `{backend}`."),
                )
            })?;
        let resolved = reg
            .resolve_session(&chosen.id)
            .map_err(|msg| super::state::fault("invalid_account", msg))?;
        let default_model = chosen
            .cached_models
            .iter()
            .find(|row| crate::agent::concrete_model(&row.id).is_some());
        Ok(BackendPlan::Switch {
            accounts_override,
            target: Some(TargetAccount {
                account_id: resolved.account_id,
                model_id: default_model.map(|m| m.id.clone()),
                sub_provider: default_model.and_then(|m| m.sub_provider.clone()),
                isolated_env: resolved.isolated_env,
            }),
        })
    }

    /// Updates a tab's execution backend, asks main to reopen its sidecar on that backend,
    /// broadcasts the updated `TAB_STATUS`, and persists the window's tab layout.
    ///
    /// - Re-selecting the already-active backend is a clean no-op (never resets the session).
    /// - Switching while a turn is actively running is rejected with a `"busy"` fault.
    /// - Local pool state is only mutated after host confirmation (`switchBackend` returns `true`).
    pub(super) async fn set_tab_backend(
        &self,
        win: i64,
        tab: &str,
        backend: crate::agent::BackendId,
    ) -> R<BackendSwitch> {
        struct BackendSwitchSnapshot {
            entry_seq: u64,
            switch_gen: u64,
            prev_backend: Option<crate::agent::BackendId>,
            prev_account_id: Option<String>,
            prev_model: Option<String>,
            prev_sub_provider: Option<String>,
        }
        let (accounts_override, target_account) = match self.backend_plan(win, tab, backend)? {
            BackendPlan::Refused => return Ok(BackendSwitch::Refused),
            BackendPlan::Unchanged => return Ok(BackendSwitch::Unchanged),
            BackendPlan::Switch {
                accounts_override,
                target,
            } => (accounts_override, target),
        };

        let check = self.with(|pool| {
            let accounts_active =
                pool.accounts_override.is_some() || crate::accounts::is_profile_configured();
            let entry = pool.entry_mut(tab)?;
            if !entry.shown_in(win) {
                return None;
            }
            if entry.busy() || entry.switching_backend {
                return Some(Err(super::state::fault(
                    "busy",
                    "Cannot switch backend while a turn or switch is actively running.",
                )));
            }
            let current = entry.backend.unwrap_or(crate::agent::BackendId::Omp);
            let same_validated_account = target_account
                .as_ref()
                .is_some_and(|t| entry.account_id.as_deref() == Some(t.account_id.as_str()));
            if current == backend && (!accounts_active || same_validated_account) {
                return Some(Ok(None));
            }
            // R7 P1-2 & R10 P1-6: Reserve the backend switch under the pool lock BEFORE asking Main
            // with a fresh monotonic `switch_gen`, and hold the reservation across any rollback so
            // no concurrent selection C can interleave or be overwritten by a late rollback!
            entry.switching_backend = true;
            entry.switch_gen = entry.switch_gen.wrapping_add(1);
            entry.switch_target = target_account
                .as_ref()
                .map(|t| (t.account_id.clone(), backend));
            Some(Ok(Some(BackendSwitchSnapshot {
                entry_seq: entry.seq,
                switch_gen: entry.switch_gen,
                prev_backend: entry.backend,
                prev_account_id: entry.account_id.clone(),
                prev_model: entry.model_id.clone(),
                prev_sub_provider: entry.sub_provider.clone(),
            })))
        });
        let Some(check) = check else {
            return Ok(BackendSwitch::Refused);
        };
        let Some(snap) = check? else {
            return Ok(BackendSwitch::Unchanged);
        };
        let clear_reservation = || {
            self.with(|pool| {
                if let Some(entry) = pool.entry_mut(tab)
                    && entry.seq == snap.entry_seq
                    && entry.switch_gen == snap.switch_gen
                {
                    entry.switching_backend = false;
                }
            });
        };
        let owns_reservation = || {
            self.with(|pool| {
                pool.entry(tab)
                    .is_some_and(|e| e.seq == snap.entry_seq && e.switch_gen == snap.switch_gen)
            })
        };
        let backend_value = match serde_json::to_value(backend) {
            Ok(v) => v,
            Err(err) => {
                clear_reservation();
                return Err(super::state::fault("invalid_params", err.to_string()));
            }
        };
        let mut ask_payload = json!({ "tab": tab, "backend": backend_value });
        if let Some(target) = &target_account {
            ask_payload["accountId"] = json!(target.account_id);
            if let Some(m) = &target.model_id {
                ask_payload["modelId"] = json!(m);
            }
            if let Some(sp) = &target.sub_provider {
                ask_payload["subProvider"] = json!(sp);
            }
            if !target.isolated_env.is_empty() {
                ask_payload["isolatedEnv"] = json!(target.isolated_env);
            }
        } else {
            ask_payload["clearAccount"] = json!(true);
        }
        let answer = match self.ask("switchBackend", ask_payload).await {
            Ok(ans) => ans,
            Err(err) => {
                clear_reservation();
                return Err(err);
            }
        };
        let confirmed = answer
            .as_bool()
            .or_else(|| answer.get("switched").and_then(Value::as_bool))
            .unwrap_or(false);
        if !confirmed {
            clear_reservation();
            return Ok(BackendSwitch::Refused);
        }
        // R9 P1-4: Re-verify that `target_account` is STILL registered, enabled, and belongs to
        // `backend` right before committing (e.g. if it was disabled/removed while awaiting Main).
        if let Some(target) = &target_account {
            let recheck = match &accounts_override {
                Some(reg) => reg.resolve_session(&target.account_id),
                None => crate::accounts::resolve_session_isolation(&target.account_id),
            };
            let still_enabled = matches!(recheck, Ok(ref res) if res.backend == backend);
            if !still_enabled {
                // R10 P1-6: Hold `switching_backend` reservation across Main's rollback AND check
                // `switch_gen` ownership so a concurrent selection C can NEVER interleave or get
                // reverted by a late rollback!
                if owns_reservation() {
                    let prev_backend_val =
                        snap.prev_backend.and_then(|b| serde_json::to_value(b).ok());
                    let _ = self
                        .ask(
                            "switchBackend",
                            json!({
                                "tab": tab,
                                "rollback": true,
                                "switchGen": snap.switch_gen,
                                "invalidateAccountId": target.account_id,
                                "backend": prev_backend_val,
                                "accountId": snap.prev_account_id,
                                "modelId": snap.prev_model,
                                "subProvider": snap.prev_sub_provider,
                            }),
                        )
                        .await;
                }
                clear_reservation();
                return Err(super::state::fault(
                    "account_disabled",
                    format!(
                        "Account `{}` was disabled or removed while switching backend.",
                        target.account_id
                    ),
                ));
            }
        }
        let owner_win = self.with(|pool| {
            let entry = pool.entry_mut(tab)?;
            if entry.seq != snap.entry_seq
                || entry.switch_gen != snap.switch_gen
                || !entry.shown_in(win)
                || entry.busy()
            {
                return None;
            }
            entry.switching_backend = false;
            // R8 P1-2: Commit backend + resolved target account atomically!
            entry.backend = Some(backend);
            if let Some(target) = &target_account {
                entry.account_id = Some(target.account_id.clone());
                entry.model_id = target.model_id.clone();
                entry.sub_provider = target.sub_provider.clone();
            } else {
                entry.account_id = None;
                entry.model_id = None;
                entry.sub_provider = None;
            }
            entry.resume_handle = None;
            Some(entry.win_id)
        });
        let Some(owner_win) = owner_win else {
            // R10 P1-6: Roll back Main's sidecar ONLY while we still hold the matching `switch_gen`
            // reservation, and release the reservation AFTER Main acknowledges rollback!
            if owns_reservation() {
                let prev_backend_val = snap.prev_backend.and_then(|b| serde_json::to_value(b).ok());
                let _ = self
                    .ask(
                        "switchBackend",
                        json!({
                            "tab": tab,
                            "rollback": true,
                            "switchGen": snap.switch_gen,
                            "backend": prev_backend_val,
                            "accountId": snap.prev_account_id,
                            "modelId": snap.prev_model,
                            "subProvider": snap.prev_sub_provider,
                        }),
                    )
                    .await;
            }
            clear_reservation();
            return Ok(BackendSwitch::Refused);
        };
        self.forward_status(tab).await?;
        self.notify_window_tabs_changed(owner_win).await?;
        Ok(BackendSwitch::Switched)
    }

    /// Atomically updates a tab's `(account_id, backend, model_id, sub_provider)` selection.
    ///
    /// - Rejects missing/unshown tabs with `"tab_not_found"` (never silently returning `true`).
    /// - Rejects with `"busy"` if a turn is actively running BEFORE any no-op short-circuit or
    ///   account resolution.
    /// - Validates that `account_id` is registered and enabled in [`crate::accounts::AccountRegistry`].
    /// - When `account_id` and `backend` are unchanged, performs a fast in-lane `set_model`
    ///   without resetting the session or clearing `resume_handle`.
    /// - When `account_id` or `backend` changed, asks main to switch the tab's backend/account,
    ///   commits pool state only after host confirmation, clears `resume_handle`, broadcasts
    ///   `TAB_STATUS`, and persists layout.
    pub(super) async fn set_tab_selection(
        &self,
        win: i64,
        tab: &str,
        account_id: &str,
        model_id: &str,
        sub_provider: Option<&str>,
    ) -> R<bool> {
        let model_id = model_id.trim();
        if model_id.is_empty() {
            return Err(super::state::fault(
                "invalid_params",
                "`modelId` must not be empty",
            ));
        }

        // Guard ordering: check tab existence and active-turn busy state BEFORE account
        // resolution and BEFORE any same-selection no-op short-circuit.
        let accounts_override = self.with(|pool| {
            let Some(entry) = pool.entry(tab).filter(|e| e.shown_in(win)) else {
                return Err(super::state::fault(
                    "tab_not_found",
                    format!("Tab `{tab}` not found."),
                ));
            };
            if entry.busy() || entry.switching_backend {
                return Err(super::state::fault(
                    "busy",
                    "Cannot switch account or model while a turn is actively running.",
                ));
            }
            Ok(pool.accounts_override.clone())
        })?;

        let resolved = match &accounts_override {
            Some(reg) => reg.resolve_session(account_id),
            None => crate::accounts::resolve_session_isolation(account_id),
        }
        .map_err(|msg| super::state::fault("invalid_account", msg))?;
        let target_backend = resolved.backend;
        let fallback;
        let (model_id, sub_provider) = if let Some(model) = crate::agent::concrete_model(model_id) {
            (model, sub_provider)
        } else {
            let registry = accounts_override
                .clone()
                .unwrap_or_else(crate::accounts::shared_registry);
            fallback = self.selection_fallback(tab, &resolved, &registry, model_id);
            let Some((model, provider)) = &fallback else {
                return Ok(false);
            };
            (model.as_str(), provider.as_deref())
        };

        enum Plan {
            Noop,
            FastModel {
                entry_seq: u64,
                switch_gen: u64,
                prev_model: Option<String>,
                prev_sub_provider: Option<String>,
            },
            SwitchAccount {
                entry_seq: u64,
                switch_gen: u64,
                prev_account_id: Option<String>,
                prev_backend: Option<crate::agent::BackendId>,
                prev_model: Option<String>,
                prev_sub_provider: Option<String>,
            },
        }

        let plan = self.with(|pool| {
            let Some(entry) = pool.entry_mut(tab).filter(|e| e.shown_in(win)) else {
                return Err(super::state::fault(
                    "tab_not_found",
                    format!("Tab `{tab}` not found."),
                ));
            };
            if entry.busy() || entry.switching_backend {
                return Err(super::state::fault(
                    "busy",
                    "Cannot switch account or model while a turn is actively running.",
                ));
            }
            let same_account = entry.account_id.as_deref() == Some(account_id)
                && entry.backend == Some(target_backend);
            if same_account {
                if entry.model_id.as_deref() == Some(model_id)
                    && entry.sub_provider.as_deref() == sub_provider
                {
                    return Ok(Plan::Noop);
                }
                // R11 P1-8: The in-lane model change holds the same reservation as an account switch.
                entry.switching_backend = true;
                entry.switch_gen = entry.switch_gen.wrapping_add(1);
                entry.switch_target = Some((account_id.to_owned(), target_backend));
                return Ok(Plan::FastModel {
                    entry_seq: entry.seq,
                    switch_gen: entry.switch_gen,
                    prev_model: entry.model_id.clone(),
                    prev_sub_provider: entry.sub_provider.clone(),
                });
            }
            // R10 P1-6: Reserve `switching_backend` with a monotonic `switch_gen` across Main's
            // switch & any rollback so concurrent switches cannot interleave or be overwritten!
            entry.switching_backend = true;
            entry.switch_gen = entry.switch_gen.wrapping_add(1);
            entry.switch_target = Some((account_id.to_owned(), target_backend));
            Ok(Plan::SwitchAccount {
                entry_seq: entry.seq,
                switch_gen: entry.switch_gen,
                prev_account_id: entry.account_id.clone(),
                prev_backend: entry.backend,
                prev_model: entry.model_id.clone(),
                prev_sub_provider: entry.sub_provider.clone(),
            })
        })?;

        match plan {
            Plan::Noop => Ok(true),
            Plan::FastModel {
                entry_seq,
                switch_gen,
                prev_model,
                prev_sub_provider,
            } => {
                let release = || {
                    self.with(|pool| {
                        if let Some(entry) = pool.entry_mut(tab)
                            && entry.seq == entry_seq
                            && entry.switch_gen == switch_gen
                        {
                            entry.switching_backend = false;
                        }
                    });
                };
                // Re-verify pool ownership & idle state right before mutating the live lane.
                let still_valid = self.with(|pool| {
                    pool.entry(tab).is_some_and(|e| {
                        e.seq == entry_seq
                            && e.switch_gen == switch_gen
                            && e.shown_in(win)
                            && !e.busy()
                    })
                });
                if !still_valid {
                    release();
                    return Ok(false);
                }
                let lane_mutated = if crate::sidecar::has_live_lane(tab) {
                    if let Err(fault) = crate::sidecar::set_tab_selection(
                        tab,
                        account_id.to_owned(),
                        target_backend,
                        model_id.to_owned(),
                        sub_provider.map(str::to_owned),
                        resolved.isolated_env.clone(),
                        resolved.custom_base_url.clone(),
                    )
                    .await
                    {
                        release();
                        return Err(fault);
                    }
                    true
                } else {
                    false
                };
                let owner_win = self.with(|pool| {
                    let entry = pool.entry_mut(tab)?;
                    if entry.seq != entry_seq
                        || entry.switch_gen != switch_gen
                        || !entry.shown_in(win)
                        || entry.busy()
                    {
                        return None;
                    }
                    entry.model_id = Some(model_id.to_owned());
                    entry.sub_provider = sub_provider.map(str::to_owned);
                    entry.switching_backend = false;
                    Some(entry.win_id)
                });
                let Some(owner_win) = owner_win else {
                    // Roll back the live lane if the pool entry changed concurrently while awaiting.
                    if lane_mutated
                        && let Some(old_model) = prev_model
                        && crate::sidecar::has_live_lane(tab)
                    {
                        let _ = crate::sidecar::set_tab_selection(
                            tab,
                            account_id.to_owned(),
                            target_backend,
                            old_model,
                            prev_sub_provider,
                            resolved.isolated_env,
                            resolved.custom_base_url,
                        )
                        .await;
                    }
                    release();
                    return Ok(false);
                };
                self.forward_status(tab).await?;
                self.notify_window_tabs_changed(owner_win).await?;
                Ok(true)
            }
            Plan::SwitchAccount {
                entry_seq,
                switch_gen,
                prev_account_id,
                prev_backend,
                prev_model,
                prev_sub_provider,
            } => {
                let clear_sel_reservation = || {
                    self.with(|pool| {
                        if let Some(entry) = pool.entry_mut(tab)
                            && entry.seq == entry_seq
                            && entry.switch_gen == switch_gen
                        {
                            entry.switching_backend = false;
                        }
                    });
                };
                let owns_sel_reservation = || {
                    self.with(|pool| {
                        pool.entry(tab)
                            .is_some_and(|e| e.seq == entry_seq && e.switch_gen == switch_gen)
                    })
                };
                // Re-verify pool entry ownership & idle state immediately before asking Main to switch.
                let still_valid_before = self.with(|pool| {
                    pool.entry(tab).is_some_and(|e| {
                        e.seq == entry_seq
                            && e.switch_gen == switch_gen
                            && e.shown_in(win)
                            && !e.busy()
                    })
                });
                if !still_valid_before {
                    clear_sel_reservation();
                    return Ok(false);
                }
                let backend_value = match serde_json::to_value(target_backend) {
                    Ok(v) => v,
                    Err(err) => {
                        clear_sel_reservation();
                        return Err(super::state::fault("invalid_params", err.to_string()));
                    }
                };
                let answer = match self
                    .ask(
                        "switchBackend",
                        json!({
                            "tab": tab,
                            "backend": backend_value,
                            "accountId": account_id,
                            "modelId": model_id,
                            "subProvider": sub_provider,
                        }),
                    )
                    .await
                {
                    Ok(ans) => ans,
                    Err(err) => {
                        clear_sel_reservation();
                        return Err(err);
                    }
                };
                let confirmed = answer
                    .as_bool()
                    .or_else(|| answer.get("switched").and_then(Value::as_bool))
                    .unwrap_or(false);
                if !confirmed {
                    clear_sel_reservation();
                    return Ok(false);
                }
                let rollback_main =
                    |prev_acct: &Option<String>,
                     prev_bk: Option<crate::agent::BackendId>,
                     prev_mdl: &Option<String>,
                     prev_sub: &Option<String>| {
                        let prev_backend_val = prev_bk.and_then(|b| serde_json::to_value(b).ok());
                        json!({
                            "tab": tab,
                            "rollback": true,
                            "switchGen": switch_gen,
                            "invalidateAccountId": account_id,
                            "backend": prev_backend_val,
                            "accountId": prev_acct,
                            "modelId": prev_mdl,
                            "subProvider": prev_sub,
                        })
                    };
                // Re-verify pool entry ownership & idle state BEFORE mutating the live lane!
                // If ownership/busy changed while awaiting Main, roll back Main's sidecar while
                // holding the reservation!
                let still_valid = self.with(|pool| {
                    pool.entry(tab).is_some_and(|e| {
                        e.seq == entry_seq
                            && e.switch_gen == switch_gen
                            && e.shown_in(win)
                            && !e.busy()
                    })
                });
                if !still_valid {
                    if owns_sel_reservation() {
                        let _ = self
                            .ask(
                                "switchBackend",
                                rollback_main(
                                    &prev_account_id,
                                    prev_backend,
                                    &prev_model,
                                    &prev_sub_provider,
                                ),
                            )
                            .await;
                    }
                    clear_sel_reservation();
                    return Ok(false);
                }
                // R9 P1-4: Re-verify that `account_id` is STILL registered, enabled, and belongs
                // to `target_backend` after awaiting Main's `switchBackend` BEFORE mutating the
                // live lane or committing the pool entry!
                let recheck = match &accounts_override {
                    Some(reg) => reg.resolve_session(account_id),
                    None => crate::accounts::resolve_session_isolation(account_id),
                };
                if !matches!(recheck, Ok(ref res) if res.backend == target_backend) {
                    if owns_sel_reservation() {
                        let _ = self
                            .ask(
                                "switchBackend",
                                rollback_main(
                                    &prev_account_id,
                                    prev_backend,
                                    &prev_model,
                                    &prev_sub_provider,
                                ),
                            )
                            .await;
                    }
                    clear_sel_reservation();
                    return Err(super::state::fault(
                        "account_disabled",
                        format!(
                            "Account `{account_id}` was disabled or removed while switching selection."
                        ),
                    ));
                }
                let lane_mutated = if crate::sidecar::has_live_lane(tab) {
                    if let Err(err) = crate::sidecar::set_tab_selection(
                        tab,
                        account_id.to_owned(),
                        target_backend,
                        model_id.to_owned(),
                        sub_provider.map(str::to_owned),
                        resolved.isolated_env,
                        resolved.custom_base_url,
                    )
                    .await
                    {
                        if owns_sel_reservation() {
                            let _ = self
                                .ask(
                                    "switchBackend",
                                    rollback_main(
                                        &prev_account_id,
                                        prev_backend,
                                        &prev_model,
                                        &prev_sub_provider,
                                    ),
                                )
                                .await;
                        }
                        clear_sel_reservation();
                        return Err(err);
                    }
                    true
                } else {
                    false
                };
                let owner_win = self.with(|pool| {
                    let entry = pool.entry_mut(tab)?;
                    if entry.seq != entry_seq
                        || entry.switch_gen != switch_gen
                        || !entry.shown_in(win)
                        || entry.busy()
                    {
                        return None;
                    }
                    entry.switching_backend = false;
                    entry.account_id = Some(account_id.to_owned());
                    entry.backend = Some(target_backend);
                    entry.model_id = Some(model_id.to_owned());
                    entry.sub_provider = sub_provider.map(str::to_owned);
                    entry.resume_handle = None;
                    if entry
                        .failure
                        .as_ref()
                        .and_then(|f| f.get("code"))
                        .and_then(Value::as_str)
                        == Some("needs_account")
                    {
                        entry.failure = None;
                        if entry.status == "error" {
                            entry.status = "asleep".to_owned();
                        }
                    }
                    Some(entry.win_id)
                });
                let Some(owner_win) = owner_win else {
                    // Roll back BOTH the live lane and Main's sidecar while holding reservation!
                    if owns_sel_reservation() {
                        let _ = self
                            .ask(
                                "switchBackend",
                                rollback_main(
                                    &prev_account_id,
                                    prev_backend,
                                    &prev_model,
                                    &prev_sub_provider,
                                ),
                            )
                            .await;
                        if lane_mutated
                            && let (Some(old_acct), Some(old_backend), Some(old_model)) =
                                (prev_account_id, prev_backend, prev_model)
                            && crate::sidecar::has_live_lane(tab)
                            && let Ok(old_resolved) =
                                crate::accounts::resolve_session_isolation(&old_acct)
                        {
                            let _ = crate::sidecar::set_tab_selection(
                                tab,
                                old_acct,
                                old_backend,
                                old_model,
                                prev_sub_provider,
                                old_resolved.isolated_env,
                                old_resolved.custom_base_url,
                            )
                            .await;
                        }
                    }
                    clear_sel_reservation();
                    return Ok(false);
                };
                self.forward_status(tab).await?;
                self.notify_window_tabs_changed(owner_win).await?;
                Ok(true)
            }
        }
    }

    /// Atomically records a verified `(account_id, backend, model_id, sub_provider)` binding on
    /// the pool entry so layout persistence & multi-window snapshots stay synced without re-entering
    /// `switchBackend`.
    ///
    /// - `rollback`: bypasses busy check so rolling back a failed live `set_model` never leaves
    ///   `pool` diverged from the live runtime.
    /// - `failover`: allows authorized Main failover even if a provider error arrived before
    ///   `turn_end` settled.
    /// - `preserve_resume_handle`: preserves `resume_handle` across same-backend account fallback.
    #[allow(clippy::too_many_arguments)]
    pub async fn record_tab_selection(
        &self,
        win: i64,
        tab: &str,
        account_id: Option<&str>,
        backend: Option<crate::agent::BackendId>,
        model_id: Option<&str>,
        sub_provider: Option<&str>,
        rollback: bool,
        failover: bool,
        preserve_resume_handle: bool,
    ) -> Result<bool, crate::server::Fault> {
        let model_id = model_id.and_then(crate::agent::concrete_model);
        // R8 P1-11: Re-validate that `account_id` is STILL registered and enabled before recording
        // it on the pool entry (e.g. if account B was disabled while a remote switch was in flight).
        if !rollback {
            let (Some(acct_id), Some(bk)) = (account_id, backend) else {
                return Ok(false);
            };
            let accounts_override = self.with(|pool| pool.accounts_override.clone());
            if accounts_override.is_some() || crate::accounts::is_profile_configured() {
                let resolved = match accounts_override {
                    Some(reg) => reg.resolve_session(acct_id),
                    None => crate::accounts::resolve_session_isolation(acct_id),
                };
                match resolved {
                    Ok(res) if res.backend == bk => {}
                    _ => return Ok(false),
                }
            }
        }
        let owner_win = self.with(|pool| {
            let entry = pool.entry_mut(tab)?;
            if !entry.shown_in(win) {
                return None;
            }
            // R11 P1-8: Failover may follow a provider error before `turn_end` settles (busy), but never moves the tab
            // to another account through a held reservation: only the lane's own mirror of the reserved target or of
            // the binding it keeps (a rolled-back switch) records meanwhile.
            if !rollback {
                if entry.switching_backend {
                    let mirrors = |acct: &str, bk| {
                        let current =
                            entry.account_id.as_deref() == Some(acct) && entry.backend == Some(bk);
                        let target = entry
                            .switch_target
                            .as_ref()
                            .is_some_and(|(a, b)| a == acct && *b == bk);
                        current || target
                    };
                    let allowed = failover
                        && match (account_id, backend) {
                            (Some(acct), Some(bk)) => mirrors(acct, bk),
                            _ => false,
                        };
                    if !allowed {
                        return None;
                    }
                } else if !failover && entry.busy() {
                    return None;
                }
            }
            // R10 P1-5: When rolling back a failed initial launch on a previously-empty/unbound
            // tab (`account_id: None`), restore the empty/unset state instead of leaving the
            // failed target account bound in the pool!
            if rollback && account_id.is_none() {
                entry.account_id = None;
                entry.backend = backend;
                entry.model_id = None;
                entry.sub_provider = None;
                entry.resume_handle = None;
                entry.status = "waiting".to_owned();
                entry.failure = Some(json!({
                    "code": "needs_account",
                    "message": "Select or add an account to start this tab.",
                }));
                return Some(entry.win_id);
            }
            // R11 P1-6: A rollback to an account that had no explicit model restores exactly that (no model), as
            // the sidecar returns to it.
            let (Some(acct_id), Some(bk)) = (account_id, backend) else {
                return None;
            };
            if model_id.is_none() && !rollback && !failover {
                return None;
            }
            let same_backend = entry.backend == Some(bk);
            let account_changed = entry.account_id.as_deref() != Some(acct_id) || !same_backend;
            entry.account_id = Some(acct_id.to_owned());
            entry.backend = Some(bk);
            if rollback || model_id.is_some() || !same_backend {
                entry.model_id = model_id.map(str::to_owned);
                entry.sub_provider = sub_provider.map(str::to_owned);
            }
            // R7 P1-5: Provider CLI & isolated OMP resume handles are profile-local (e.g. Codex
            // `threadId` inside `CODEX_HOME`). Never carry them across different accounts! The account a handle records
            // as its owner is not another one: a held tab bound to it keeps its own thread.
            let can_preserve_handle = preserve_resume_handle
                && same_backend
                && (bk.kind() == crate::agent::BackendKind::DirectApi
                    || entry
                        .resume_handle
                        .as_ref()
                        .is_some_and(|handle| handle.account_id() == Some(acct_id)));
            if account_changed && !can_preserve_handle {
                entry.resume_handle = None;
            }
            if entry
                .failure
                .as_ref()
                .and_then(|f| f.get("code"))
                .and_then(Value::as_str)
                == Some("needs_account")
            {
                entry.failure = None;
                if entry.status == "error" {
                    entry.status = "asleep".to_owned();
                }
            }
            Some(entry.win_id)
        });
        let Some(owner_win) = owner_win else {
            return Ok(false);
        };
        self.forward_status(tab).await?;
        self.notify_window_tabs_changed(owner_win).await?;
        Ok(true)
    }

    // ---- window routing -----------------------------------------------------------------------------------------

    /// An explicitly addressed tab must be shown in the window. With no tab id, use the active
    /// tab, or the first shown there if the window is between active tabs.
    pub(super) fn entry_for_window<'a>(
        pool: &'a Pool,
        win: i64,
        tab: Option<&str>,
    ) -> Option<&'a Entry> {
        if let Some(tab) = tab {
            return pool.entry(tab).filter(|entry| entry.shown_in(win));
        }
        let active = pool
            .active_by_window
            .get(&win)
            .and_then(|tab| pool.entry(tab))
            .filter(|entry| entry.shown_in(win));
        active.or_else(|| pool.entries.iter().find(|entry| entry.shown_in(win)))
    }

    pub(super) fn tab_for_window(&self, win: i64) -> Value {
        self.with(|pool| {
            opt(Ctx::entry_for_window(pool, win, None).map(|entry| entry.tab_id.clone()))
        })
    }

    pub(super) fn tab_for_window_tab(&self, win: i64, tab: &str) -> Value {
        self.with(|pool| {
            opt(Ctx::entry_for_window(pool, win, Some(tab)).map(|entry| entry.tab_id.clone()))
        })
    }

    /// `tabTarget`: one tab of `win` (`tab`, or its active tab) with what a handler routes it by.
    pub(super) fn tab_target(&self, win: i64, tab: Option<&str>) -> Value {
        self.with(|pool| {
            let Some(entry) = Ctx::entry_for_window(pool, win, tab.filter(|tab| !tab.is_empty()))
            else {
                return Value::Null;
            };
            let mut target = Map::new();
            target.insert("tabId".into(), Value::from(entry.tab_id.clone()));
            if let Some(device) = &entry.device {
                target.insert("device".into(), Value::from(device.clone()));
            }
            target.insert("winId".into(), Value::from(entry.win_id));
            target.insert("sessionFile".into(), opt(entry.session_file.clone()));
            Value::Object(target)
        })
    }

    /// Whether window `win`'s active tab is this computer's own: shown and owned by `win`, no paired device's and no
    /// paired device's view of it (main's `tabTarget` and `isHostedView` checks in the former `wsl-project-ipc.ts`).
    pub(super) fn window_has_own_tab(&self, win: i64) -> bool {
        self.with(|pool| {
            Ctx::entry_for_window(pool, win, None).is_some_and(|entry| {
                entry.device.is_none() && entry.win_id == win && !entry.hosted_view
            })
        })
    }

    pub(super) fn window_of_tab(&self, tab: &str) -> Value {
        self.with(|pool| {
            pool.entry(tab)
                .map_or(Value::Null, |entry| Value::from(entry.win_id))
        })
    }

    pub(super) fn windows_showing_tab(&self, tab: &str) -> Value {
        self.with(|pool| json!(pool.entry(tab).map(Pool::windows_of).unwrap_or_default()))
    }

    /// Every live tab, in acquisition order.
    pub(super) fn tab_ids(&self) -> Value {
        self.with(|pool| {
            json!(
                pool.entries
                    .iter()
                    .map(|entry| entry.tab_id.clone())
                    .collect::<Vec<_>>()
            )
        })
    }

    /// Every window that owns a live tab, in tab acquisition order.
    fn owning_windows(&self) -> Vec<i64> {
        self.with(|pool| {
            let mut seen = HashSet::new();
            pool.entries
                .iter()
                .map(|entry| entry.win_id)
                .filter(|win| seen.insert(*win))
                .collect()
        })
    }

    pub(super) fn tab_windows(&self) -> Value {
        json!(self.owning_windows())
    }

    pub(super) fn active_tab_for_window(&self, win: i64) -> Value {
        self.with(|pool| opt(pool.active_by_window.get(&win).cloned()))
    }

    /// The windows that show a tab, with the tab each shows as its active one, in the order the windows came: where
    /// app-wide state goes (the desktop slot's events, a channel of its own). A window without a tab has no use for it.
    pub(super) fn broadcast_targets(&self) -> Value {
        self.with(|pool| {
            let list: Vec<Value> = pool
                .active_by_window
                .iter()
                .filter(|(win, tab)| pool.entry(tab).is_some_and(|entry| entry.shown_in(**win)))
                .map(|(win, tab)| json!([win, tab]))
                .collect();
            Value::Array(list)
        })
    }

    /// Which tabs wait on one provider together (`model_wait.rs`'s counts), narrowed to the tabs the pool knows, to
    /// the windows that show the pool's tabs.
    pub(super) fn model_wait_together(&self, together: &std::collections::BTreeMap<String, u64>) {
        let tabs: Map<String, Value> = self.with(|pool| {
            together
                .iter()
                .filter(|(key, _)| pool.has(key))
                .map(|(key, count)| (key.clone(), Value::from(*count)))
                .collect()
        });
        let wins: Vec<i64> = self.with(|pool| {
            pool.active_by_window
                .iter()
                .filter(|(win, tab)| pool.entry(tab).is_some_and(|entry| entry.shown_in(**win)))
                .map(|(win, _)| *win)
                .collect()
        });
        self.send(wins, "MODEL_WAIT_TOGETHER", json!({"tabs": tabs}));
    }

    // ---- sessions' owners ---------------------------------------------------------------------------------------

    pub(super) fn session_owner(&self, path: &str, device: Option<&str>) -> Value {
        self.with(|pool| {
            pool.find_owner(device, path).map_or(
                Value::Null,
                |(_, owner)| json!({"tabId": owner.tab_id, "winId": owner.win_id}),
            )
        })
    }

    /// Whether the owner tab of `sessionPath` has a process holding that session in memory: a child that is still
    /// running always counts, whatever the status says.
    pub(super) async fn session_owner_is_live(&self, path: &str, device: Option<&str>) -> R<bool> {
        let found = self.with(|pool| {
            pool.owner_entry(device, path)
                .map(|entry| (entry.tab_id.clone(), entry.status.clone()))
        });
        let Some((tab, status)) = found else {
            return Ok(false);
        };
        let facts = self.facts(std::slice::from_ref(&tab)).await?;
        if facts[tab.as_str()]["processAlive"].as_bool() == Some(true) {
            return Ok(true);
        }
        Ok(!matches!(status.as_str(), "asleep" | "exited" | "error"))
    }

    /// The owner BLOCKING `tab`'s attach to `sessionPath`: the file's current owner when it is a different tab.
    pub(super) fn foreign_session_owner(&self, tab: Option<&str>, path: &str) -> Value {
        self.with(|pool| {
            let device = tab
                .and_then(|tab| pool.entry(tab))
                .and_then(|entry| entry.device.clone());
            match pool.find_owner(device.as_deref(), path) {
                Some((_, owner)) if Some(owner.tab_id.as_str()) != tab => {
                    json!({"tabId": owner.tab_id, "winId": owner.win_id})
                }
                _ => Value::Null,
            }
        })
    }

    pub(super) async fn note_session_file(&self, tab: &str, file: Option<&str>) -> R<()> {
        let Some((previous, win)) = self.with(|pool| {
            pool.entry(tab)
                .map(|entry| (entry.session_file.clone(), entry.win_id))
        }) else {
            return Ok(());
        };
        match file.filter(|file| !file.is_empty()) {
            Some(file) => self.register_session_file(tab, file).await?,
            None => self.unregister_session_file(tab).await?,
        }
        let changed = self.with(|pool| {
            pool.entry(tab)
                .is_some_and(|entry| entry.session_file != previous)
        });
        if changed {
            self.forward_status(tab).await?;
            self.notify_window_tabs_changed(win).await?;
        }
        Ok(())
    }

    /// Re-root a tab to its live session's cwd; true when the cwd changed.
    pub(super) async fn adopt_session_cwd(&self, tab: &str, cwd: &str) -> R<bool> {
        let Some((seq, win, previous)) = self.with(|pool| {
            pool.entry(tab)
                .map(|entry| (entry.seq, entry.win_id, entry.cwd.clone()))
        }) else {
            return Ok(false);
        };
        if cwd.is_empty() {
            return Ok(false);
        }
        let changed = self
            .ask("adoptCwd", json!({"tab": tab, "cwd": cwd}))
            .await?;
        if changed.as_bool() != Some(true) {
            return Ok(false);
        }
        let current = self.with(|pool| {
            let Some(entry) = pool.entry_mut(tab).filter(|entry| entry.seq == seq) else {
                return false;
            };
            if entry.device.is_none() && !entry.hosted_view {
                if entry.cwd == previous {
                    entry.cwd = Some(cwd.to_owned());
                }
                return entry.cwd.as_deref() == Some(cwd);
            }
            true
        });
        if !current {
            return Ok(false);
        }
        self.forward_status(tab).await?;
        self.notify_window_tabs_changed(win).await?;
        Ok(true)
    }

    // ---- requests, for pages that loaded later -------------------------------------------------------------------

    /// Each of this window's tabs' status texts, widgets and title, for a page that loaded after they were sent.
    pub(super) fn extension_ui_state(&self, win: i64) -> Value {
        self.with(|pool| {
            let mut shown = Vec::new();
            for entry in &pool.entries {
                let Some(state) = entry.ui_state.as_ref().filter(|_| entry.shown_in(win)) else {
                    continue;
                };
                for request in state.values() {
                    shown.push(json!({"tabId": entry.tab_id, "request": request}));
                }
            }
            Value::Array(shown)
        })
    }

    /// The asks and approvals this window's tabs still wait on, for a page that loaded after they were raised.
    pub(super) fn open_requests(&self, win: i64) -> Value {
        self.requests_of(win, true)
    }

    /// The asks this window's tabs wait on. `shown`: as the window shows them (a question a bot holds is none of its
    /// own; an escalated one shows under the bot's chat). Otherwise every ask under the tab that raised it, as the
    /// control tools read them (`control_tabs`).
    fn requests_of(&self, win: i64, shown: bool) -> Value {
        self.with(|pool| {
            let ids: Vec<String> = pool.request_bodies.keys().cloned().collect();
            let mut open = Vec::new();
            for id in ids {
                let Some(owner) = pool.request_owners.get(&id).copied() else {
                    pool.request_bodies.remove(&id);
                    pool.sign_in_requests.remove(&id);
                    continue;
                };
                if shown && let Some(routed) = pool.routed.get(&id) {
                    // An escalated ask shows in its bot's chat, where the owner answers it.
                    if let super::state::Routed::Escalated(chat) = routed
                        && pool.entry(chat).is_some_and(|entry| entry.shown_in(win))
                        && !pool.answering.contains(&id)
                        && let Some((frame, _)) = Self::escalated_frame(pool, &id, chat)
                    {
                        open.push(frame);
                    }
                    continue;
                }
                if !pool.by_seq(owner).is_some_and(|entry| entry.shown_in(win)) {
                    continue;
                }
                if let Some(item) = Self::open_request(pool, owner, &id) {
                    open.push(item);
                }
            }
            Value::Array(open)
        })
    }

    fn open_request(pool: &mut Pool, seq: u64, id: &String) -> Option<Value> {
        let held = pool.request_bodies.get(id)?.clone();
        let sign_in = Ctx::sign_in_mark(pool, seq, &held.request, held.kinds);
        if sign_in.is_none() && pool.answering.contains(id) {
            return None;
        }
        let mut item = Map::new();
        item.insert(
            "tabId".into(),
            Value::from(pool.by_seq(seq)?.tab_id.clone()),
        );
        item.insert("request".into(), held.request);
        if let Some(mark) = sign_in {
            item.insert("signIn".into(), mark);
        }
        Some(Value::Object(item))
    }

    pub(super) fn replay_viewer_questions(&self, seq: u64, win: i64) {
        self.with(|pool| {
            if !pool.by_seq(seq).is_some_and(|entry| entry.shown_in(win)) {
                return;
            }
            let ids: Vec<_> = pool
                .request_owners
                .iter()
                .filter(|(_, owner)| **owner == seq)
                .map(|(id, _)| id.clone())
                .collect();
            for id in ids {
                if let Some(frame) = Self::replayed_question(pool, seq, &id) {
                    self.send(vec![win], "EXTENSION_UI", frame);
                }
            }
        });
    }

    pub(super) fn replay_failed_question(&self, seq: u64, id: &String) {
        self.with(|pool| {
            if pool.request_owners.get(id) != Some(&seq) {
                return;
            }
            if let Some(super::state::Routed::Escalated(chat)) = pool.routed.get(id) {
                if let Some((mut frame, wins)) = Self::escalated_frame(pool, id, chat) {
                    frame["resent"] = Value::Bool(true);
                    self.send(wins, "EXTENSION_UI", frame);
                }
                return;
            }
            if let Some(frame) = Self::replayed_question(pool, seq, id)
                && let Some(entry) = pool.by_seq(seq)
            {
                self.send(Pool::windows_of(entry), "EXTENSION_UI", frame);
            }
        });
    }

    fn replayed_question(pool: &mut Pool, seq: u64, id: &String) -> Option<Value> {
        // A question a bot holds (or agentctl is placing) is no window's to show again.
        if pool.routed.contains_key(id) {
            return None;
        }
        let mut frame = Self::open_request(pool, seq, id)?;
        if frame.get("signIn").is_some() {
            return None;
        }
        frame["resent"] = Value::Bool(true);
        Some(frame)
    }

    // ---- what the other computers' views read ---------------------------------------------------------------------

    pub(super) async fn resume_facts(&self) -> R<Value> {
        let tabs: Vec<String> = self.with(|pool| {
            pool.entries
                .iter()
                .filter(|entry| !entry.hosted_view)
                .map(|entry| entry.tab_id.clone())
                .collect()
        });
        let facts = self.location_facts(&tabs).await?;
        Ok(self.with(|pool| {
            let asking: HashSet<u64> = pool.request_owners.values().copied().collect();
            let list: Vec<Value> = pool
                .entries
                .iter()
                .filter(|entry| !entry.hosted_view)
                .map(|entry| {
                    let run = &entry.tracking.run;
                    let mut fact = Map::new();
                    fact.insert("tabId".into(), Value::from(entry.tab_id.clone()));
                    fact.insert("winId".into(), Value::from(entry.win_id));
                    fact.insert("cwd".into(), facts[entry.tab_id.as_str()]["cwd"].clone());
                    fact.insert("kind".into(), Value::from(entry.kind.clone()));
                    fact.insert(
                        "running".into(),
                        Value::from(run.running || entry.quota_retry.is_some()),
                    );
                    fact.insert("stopped".into(), Value::from(entry.tracking.stopped));
                    fact.insert(
                        "awaitingUi".into(),
                        Value::from(asking.contains(&entry.seq)),
                    );
                    fact.insert(
                        "awaitingConnection".into(),
                        Value::from(entry.awaiting_connection),
                    );
                    if let Some(device) = entry.device.as_ref().filter(|device| !device.is_empty())
                    {
                        fact.insert("device".into(), Value::from(device.clone()));
                    }
                    if let Some(file) = entry.session_file.as_ref().filter(|file| !file.is_empty())
                    {
                        fact.insert("sessionFile".into(), Value::from(file.clone()));
                    }
                    if entry.quota_retry.is_none()
                        && let Some(last) = entry.tracking.numbered_outcome()
                    {
                        fact.insert("lastRun".into(), last);
                    }
                    if entry.tracking.retry_blocked {
                        fact.insert("retryBlocked".into(), Value::Bool(true));
                    }
                    if let Some(retry) = &entry.tracking.retry {
                        // One object per `auto_retry_start`: main hands the same object out while this id stands.
                        fact.insert(
                            "retry".into(),
                            json!({"errorMessage": retry.error_message, "id": retry.serial}),
                        );
                    }
                    if entry.touched > 0 {
                        fact.insert("touched".into(), Value::from(entry.touched));
                    }
                    if entry.prompted > 0 {
                        fact.insert("prompted".into(), Value::from(entry.prompted));
                    }
                    if entry.exits > 0 {
                        fact.insert("exits".into(), Value::from(entry.exits));
                    }
                    if run.settling() {
                        fact.insert("settling".into(), Value::from(true));
                    }
                    if entry.tracking.goal_active {
                        fact.insert("goalActive".into(), Value::from(true));
                    }
                    if let Some(prompt) = &entry.unsaved_prompt {
                        fact.insert("unsavedPrompt".into(), Value::from(prompt.clone()));
                    }
                    if let Some(backend) = entry
                        .backend
                        .filter(|backend| *backend != crate::agent::BackendId::Omp)
                    {
                        fact.insert("nonOmpBackend".into(), Value::Bool(true));
                        if let Ok(value) = serde_json::to_value(backend) {
                            fact.insert("backend".into(), value);
                        }
                        if let Some(handle) = entry.resume_handle.as_ref()
                            && let Ok(value) = serde_json::to_value(handle)
                        {
                            fact.insert("resumeHandle".into(), value);
                        }
                    }
                    if let Some(opener) =
                        entry.opened_by.as_ref().filter(|opener| !opener.is_empty())
                    {
                        fact.insert("openedBy".into(), Value::from(opener.clone()));
                    }
                    if let Some(opener) = entry
                        .opened_by_session
                        .as_ref()
                        .filter(|opener| !opener.is_empty())
                    {
                        fact.insert("openedBySession".into(), Value::from(opener.clone()));
                    }
                    if entry.device.is_none()
                        && (Pool::is_worker(entry) || entry.worktree.is_some())
                    {
                        let mut binding = Map::new();
                        entry.save_bindings(&mut binding, pool.max_former_tab_ids);
                        fact.insert("workerBinding".into(), Value::Object(binding));
                    }
                    Value::Object(fact)
                })
                .collect();
            Value::Array(list)
        }))
    }

    /// The sessions this computer's windows run, for the one summary builder: which ask each tab holds now. A tab on a
    /// paired host and a view of a device's tab here are left out.
    pub(super) fn summary_sources(&self) -> Value {
        self.with(|pool| {
            let mut asks = pool.summary_requests(|chat| pool.entry(chat).map(|e| e.seq));
            let list: Vec<Value> = pool
                .entries
                .iter()
                .filter(|entry| entry.device.is_none() && !entry.hosted_view)
                .map(|entry| {
                    let Some(requests) = asks.remove(&entry.seq) else {
                        return json!({"tabId": entry.tab_id, "ask": null});
                    };
                    let mut source =
                        json!({"tabId": entry.tab_id, "ask": Pool::summary_ask_kind(&requests)});
                    source["requests"] = Value::Array(requests);
                    source
                })
                .collect();
            Value::Array(list)
        })
    }

    /// Only the lanes this host owns and the person has actually started, including an unsaved first turn.
    pub(super) async fn owner_lanes(&self) -> R<Value> {
        let tabs = self.with(|pool| {
            pool.entries
                .iter()
                .filter(|entry| {
                    entry.device.is_none()
                        && !entry.hosted_view
                        && !entry.unstarted
                        && !entry.placeholder
                })
                .map(|entry| (entry.tab_id.clone(), None))
                .collect::<Vec<_>>()
        });
        let facts = self.summary_facts_all(&tabs).await?;
        let rows = facts.as_array().into_iter().flatten().filter_map(|f| {
            let tab = f["tabId"].as_str()?;
            self.with(|pool| {
                let e = pool.entry_mut(tab)?;
                if e.device.is_some() || e.hosted_view || e.unstarted || e.placeholder { return None; }
                let (owner,stamp) = crate::sessions::ipc::label_lane(&mut e.catalog_identity,e.session_file.as_deref());
                let e=pool.entry(tab)?;
                Some(json!({
                    "ownerRef":owner,"stamp":stamp,"tabId":tab,"sessionPath":e.session_file,
                    "continuedFrom":e.catalog_identity.continued_from,
                    "cwd":f["cwd"],"kind":e.kind,"title":f["title"],"status":f["status"],"backend":e.backend,
                    "journalId":e.resume_handle.as_ref().filter(|h| Some(h.backend) == e.backend).and_then(|h| h.journal_id()),
                    "openedBySession": Self::local_entry_opener(pool, e)
                }))
            })
        }).collect();
        Ok(Value::Array(rows))
    }

    /// One summary source's facts now (null once its tab is gone); `ask` is the one `summary_sources` found.
    pub(super) async fn summary_facts(&self, tab: &str, ask: Option<&str>) -> R<Value> {
        if !self.with(|pool| pool.has(tab)) {
            return Ok(Value::Null);
        }
        let cwd = self.cwd_of(tab).await?;
        Ok(self.with(|pool| {
            pool.entry(tab).map_or(Value::Null, |entry| {
                Self::summary_facts_with(pool, entry, ask, &cwd)
            })
        }))
    }

    /// The facts of every source `summarySources` named (`[{tab, ask}]`), in one question for their folders: what the
    /// summary builder reads of each tab when it rebuilds, in one call. A tab that is gone reads null.
    pub(super) async fn summary_facts_all(&self, sources: &[(String, Option<String>)]) -> R<Value> {
        let live = self.with(|pool| {
            let ids: HashSet<_> = pool.entries.iter().map(|entry| &entry.tab_id).collect();
            sources
                .iter()
                .map(|(tab, _)| tab)
                .filter(|tab| ids.contains(tab))
                .collect::<HashSet<_>>()
        });
        let external = self
            .external_locations(|entry| live.contains(&entry.tab_id))
            .await?;
        Ok(self.with(|pool| {
            // Index after the callback so closed tabs vanish. Keep source order, duplicate
            // requests (with independent asks) and the null slot of a missing tab.
            let entries: HashMap<_, _> = pool
                .entries
                .iter()
                .filter(|entry| live.contains(&entry.tab_id))
                .map(|entry| (&entry.tab_id, entry))
                .collect();
            Value::Array(
                sources
                    .iter()
                    .map(|(tab, ask)| {
                        let Some(entry) = entries.get(tab) else {
                            return Value::Null;
                        };
                        let cwd = match &entry.cwd {
                            Some(cwd) => cwd.as_str(),
                            None => match external.get(tab.as_str()) {
                                Some(fact) => fact["cwd"].as_str().unwrap_or_default(),
                                None => return Value::Null,
                            },
                        };
                        Self::summary_facts_with(pool, entry, ask.as_deref(), cwd)
                    })
                    .collect(),
            )
        }))
    }

    pub(super) fn summary_facts_with(
        pool: &Pool,
        entry: &Entry,
        ask: Option<&str>,
        cwd: &str,
    ) -> Value {
        let payload = pool.tab_status(entry, cwd);
        let mut facts = Map::new();
        if entry.win_id == super::peer::HOST
            && entry.device.is_none()
            && !entry.hosted_view
            && let Some((device, _)) = super::peer::owner(&entry.tab_id)
            && let Some(desktop) = &pool.desktop
            && crate::prefs::get(
                &desktop.profile.join("prefs.json").to_string_lossy(),
                "remote.hostEnabled",
            )
            .is_ok_and(|v| v == Some(Value::Bool(true)))
            && let Some(name) = crate::remote::devices::naming::sole()
                .ok()
                .and_then(|d| d.paired_name(&device))
        {
            if super::waits_for_device(&entry.tab_id) {
                facts.insert("waitsForDevice".into(), Value::String(name.clone()));
            }
            facts.insert("openFor".into(), Value::String(name));
        }
        entry.page.summary_agents(&mut facts);
        facts.insert("sessionPath".into(), opt(entry.session_file.clone()));
        facts.insert("tabId".into(), Value::from(entry.tab_id.clone()));
        facts.insert("cwd".into(), payload["cwd"].clone());
        facts.insert("kind".into(), Value::from(entry.kind.clone()));
        facts.insert("status".into(), payload["status"].clone());
        for key in ["settling", "compacting"] {
            if payload.get(key).and_then(Value::as_bool) == Some(true) {
                facts.insert(key.into(), Value::from(true));
            }
        }
        if let Some(since) = payload.get("runningSince") {
            facts.insert("since".into(), since.clone());
        }
        if let Some(ask) = ask {
            facts.insert("ask".into(), Value::from(ask));
        }
        for key in ["awaitingConnection", "sessionHeld", "queued"] {
            if payload.get(key).and_then(Value::as_bool) == Some(true) {
                facts.insert(key.into(), Value::from(true));
            }
        }
        if let Some(failure) = &entry.failure {
            facts.insert("failure".into(), failure.clone());
        }
        if let Some(id) = &entry.session_id {
            facts.insert("sessionId".into(), Value::from(id.clone()));
        }
        if let Some(title) = entry
            .title
            .clone()
            .flatten()
            .filter(|title| !title.is_empty())
        {
            facts.insert("title".into(), Value::from(title));
        }
        if let Some(title) = entry
            .auto_title
            .clone()
            .flatten()
            .filter(|title| !title.is_empty())
        {
            facts.insert("autoTitle".into(), Value::from(title));
        }
        Value::Object(facts)
    }

    fn local_entry_opener(pool: &Pool, entry: &Entry) -> Option<String> {
        if entry.device.is_some() || entry.hosted_view || entry.opened_by_device.is_some() {
            return None;
        }
        let from_tab = entry
            .opened_by
            .as_ref()
            .and_then(|tab| pool.entry(tab))
            .and_then(|opener| opener.session_file.clone());
        from_tab
            .or_else(|| entry.opened_by_session.clone())
            .filter(|opener| {
                !opener.is_empty() && entry.session_file.as_deref() != Some(opener.as_str())
            })
    }

    /// Who opened what in this computer's windows: child session file → its opener's file.
    pub(super) fn session_openers(&self) -> Value {
        self.with(|pool| {
            let mut openers: Vec<(String, String)> = Vec::new();
            for entry in &pool.entries {
                let Some(file) = entry.session_file.as_ref().filter(|file| !file.is_empty()) else {
                    continue;
                };
                if let Some(opener) = Self::local_entry_opener(pool, entry) {
                    match openers.iter_mut().find(|(child, _)| child == file) {
                        Some((_, slot)) => *slot = opener,
                        None => openers.push((file.clone(), opener)),
                    }
                }
            }
            json!(openers)
        })
    }

    /// The tabs of this computer's windows that run on a paired device and that a session of this computer opened.
    pub(super) async fn remote_opened_tabs(&self) -> R<Value> {
        let tabs: Vec<String> = self.with(|pool| {
            pool.entries
                .iter()
                .filter(|entry| {
                    entry.device.is_some() && !entry.hosted_view && entry.session_file.is_some()
                })
                .map(|entry| entry.tab_id.clone())
                .collect()
        });
        if tabs.is_empty() {
            return Ok(json!([]));
        }
        let facts = self.facts(&tabs).await?;
        Ok(self.with(|pool| {
            let list: Vec<Value> = tabs
                .iter()
                .filter_map(|tab| {
                    let entry = pool.entry(tab)?;
                    let opener = entry
                        .opened_by
                        .as_ref()
                        .and_then(|opener| pool.entry(opener));
                    let opened_by = match opener {
                        Some(opener) if opener.device.is_some() => None,
                        Some(opener) => opener.session_file.clone(),
                        None if entry.opened_by_device.is_none() => entry.opened_by_session.clone(),
                        None => None,
                    }
                    .filter(|file| !file.is_empty())?;
                    let cwd = facts[tab.as_str()]["cwd"].as_str().unwrap_or("");
                    let payload = pool.tab_status(entry, cwd);
                    let mut item = Map::new();
                    item.insert("tabId".into(), Value::from(entry.tab_id.clone()));
                    item.insert("device".into(), opt(entry.device.clone()));
                    item.insert("sessionPath".into(), opt(entry.session_file.clone()));
                    item.insert("cwd".into(), payload["cwd"].clone());
                    item.insert("kind".into(), Value::from(entry.kind.clone()));
                    item.insert("openedBySession".into(), Value::from(opened_by));
                    item.insert("status".into(), payload["status"].clone());
                    if let Some(title) = payload
                        .get("title")
                        .and_then(Value::as_str)
                        .filter(|title| !title.is_empty())
                    {
                        item.insert("title".into(), Value::from(title));
                    }
                    if let Some(task) = &entry.task {
                        item.insert("task".into(), Value::from(task.clone()));
                    }
                    if payload.get("compacting").and_then(Value::as_bool) == Some(true) {
                        item.insert("compacting".into(), Value::from(true));
                    }
                    if let Some(worktree) = &entry.worktree {
                        item.insert("worktree".into(), worktree.clone());
                    }
                    if let Some(last) = payload.get("lastRun") {
                        item.insert("lastRun".into(), last.clone());
                    }
                    Some(Value::Object(item))
                })
                .collect();
            Value::Array(list)
        }))
    }

    /// The session files this computer's windows' tabs hold (a phone page's included).
    pub(super) fn window_session_files(&self) -> Value {
        self.with(|pool| {
            let mut files: Vec<String> = Vec::new();
            for entry in &pool.entries {
                if entry.device.is_some() || entry.hosted_view {
                    continue;
                }
                if let Some(file) = entry.session_file.as_ref().filter(|file| !file.is_empty())
                    && !files.contains(file)
                {
                    files.push(file.clone());
                }
            }
            json!(files)
        })
    }

    pub(super) fn session_file_of(&self, tab: &str) -> Value {
        self.with(|pool| opt(pool.entry(tab).and_then(|entry| entry.session_file.clone())))
    }

    pub(super) fn former_tab_ids(&self, tab: &str) -> Vec<String> {
        self.with(|pool| {
            pool.entry(tab)
                .map(Entry::former_tab_ids)
                .unwrap_or_default()
                .to_vec()
        })
    }

    /// Whether any tab of the pool runs a turn (the inventory's `inFlight`, bot workers and background turns
    /// included): this computer's keep-awake while it is used (`hub/desktop/awake.rs`).
    pub(super) fn any_in_flight(&self) -> bool {
        self.with(|pool| {
            pool.entries
                .iter()
                .any(|entry| !entry.hosted_view && entry.busy())
        })
    }

    pub(super) fn tab_inventory(&self) -> Value {
        self.with(|pool| {
            let list: Vec<Value> = pool
                .entries
                .iter()
                .filter(|entry| !entry.hosted_view)
                .map(|entry| json!({"windowId": entry.win_id, "tabId": entry.tab_id, "inFlight": entry.busy()}))
                .collect();
            Value::Array(list)
        })
    }

    /// Each window in acquisition order, with every ask under the tab that raised it.
    /// A question a bot holds is still that session's to answer.
    pub(super) async fn control_windows(&self) -> R<Vec<ControlWindow>> {
        let wins = self.owning_windows();
        let mut windows = Vec::with_capacity(wins.len());
        for win in wins {
            windows.push(ControlWindow {
                win,
                tabs: self.tabs_for_window(win).await?,
                asks: self.requests_of(win, false),
            });
        }
        Ok(windows)
    }

    /// `controlTabs` also includes viewer rows and reports each row's owner.
    pub(super) async fn control_tabs(&self) -> R<Value> {
        let windows = self.control_windows().await?;
        let desktop = self.out.id() == super::DESKTOP;
        Ok(self.with(|pool| {
            let entries = pool.control_entries();
            Value::Array(windows.into_iter().map(|mut window| {
                for row in &mut window.tabs {
                    let tab = row["tabId"].as_str().unwrap_or_default();
                    if let Some(entry) = entries.get(tab) {
                        let mut fields = Map::from_iter(entry.control_fields(row, desktop));
                        fields.insert("owner".into(), entry.win_id.into());
                        row["control"] = Value::Object(fields);
                    } else {
                        row["control"] = json!({"facts":null, "formerIds":[], "hasDraft":false,
                            "sessionMoved":true, "owner":null});
                    }
                }
                let mut group = json!({"win":window.win});
                group["tabs"] = Value::Array(window.tabs);
                group["asks"] = window.asks;
                group
            }).collect())
        }))
    }

    pub(super) async fn memory_tabs(&self) -> R<Value> {
        let tabs: Vec<String> = self.with(|pool| {
            pool.entries
                .iter()
                .filter(|entry| !entry.hosted_view && entry.device.is_none())
                .map(|entry| entry.tab_id.clone())
                .collect()
        });
        let mut list = Vec::new();
        let facts = self.facts(&tabs).await?;
        for tab in &tabs {
            let Some((
                quiet,
                agent_owned,
                worker_done,
                label,
                backend,
                resume_handle,
                session_path,
                bot_chat_id,
            )) = self.with(|pool| {
                let entry = pool.entry(tab)?;
                let tab_facts = &facts[tab.as_str()];
                let quiet = pool.is_quiet(tab, tab_facts);
                let agent_owned = Pool::is_worker(entry);
                let worker_done = agent_owned && pool.is_worker_done(tab, tab_facts);
                let label = entry
                    .title
                    .clone()
                    .flatten()
                    .filter(|title| !title.is_empty())
                    .or_else(|| {
                        entry
                            .auto_title
                            .clone()
                            .flatten()
                            .filter(|title| !title.is_empty())
                    })
                    .unwrap_or_else(|| entry.tab_id.clone());
                Some((
                    quiet,
                    agent_owned,
                    worker_done,
                    label,
                    entry.backend,
                    entry.resume_handle.clone(),
                    entry.session_file.clone(),
                    entry.bot_chat_id.clone(),
                ))
            })
            else {
                continue;
            };
            let mut item = Map::new();
            item.insert("tabId".into(), Value::from(tab.clone()));
            item.insert("cwd".into(), facts[tab.as_str()]["cwd"].clone());
            item.insert(
                "alive".into(),
                Value::from(facts[tab.as_str()]["processAlive"].as_bool() == Some(true)),
            );
            if let Some(path) = session_path {
                item.insert("sessionPath".into(), Value::from(path));
            }
            // The bot chat it belongs to (resource usage names its bot).
            if let Some(id) = bot_chat_id {
                item.insert("botChatId".into(), Value::from(id));
            }
            if let Some(pid) = facts[tab.as_str()].get("pid").filter(|pid| !pid.is_null()) {
                item.insert("pid".into(), pid.clone());
            }
            // The lane its sidecar runs now: a provider CLI's children are registered under it (`procs::live_cli`).
            if let Some(lane) = facts[tab.as_str()]["laneTab"].as_str() {
                item.insert("laneTab".into(), Value::from(lane));
                // ACP starts its persistent child on the first turn, after the initial pid-less ready event.
                // Multiple registered roots can still be draining work and do not qualify for a sweep.
                if matches!(backend, Some(crate::agent::BackendId::ProviderCli(_)))
                    && !item.contains_key("pid")
                    && let [pid] = crate::procs::live_cli::of_lane(lane).as_slice()
                {
                    item.insert("pid".into(), (*pid).into());
                }
            }
            item.insert("label".into(), Value::from(label));
            item.insert("quiet".into(), Value::from(quiet));
            if agent_owned {
                item.insert("agentOwned".into(), Value::from(true));
                item.insert("workerDone".into(), Value::from(worker_done));
            }
            // Which backend runs it and whether that backend can sleep and wake (`AgentAdapter::hibernate`): the
            // hibernation engine reads them so a Direct API tab (no process) can sleep and a generic terminal never
            // tries. No backend recorded is omp.
            if let Some(backend) = backend {
                item.insert(
                    "backend".into(),
                    serde_json::to_value(backend).unwrap_or(Value::Null),
                );
            }
            let supports = backend.map_or(
                crate::agent::AgentCapabilities::omp(),
                crate::agent::BackendId::capabilities,
            );
            item.insert(
                "supportsHibernation".into(),
                Value::from(supports.idle_hibernation),
            );
            if let Some(handle) = resume_handle {
                item.insert(
                    "resumeHandle".into(),
                    serde_json::to_value(handle).unwrap_or(Value::Null),
                );
            }
            list.push(Value::Object(item));
        }
        Ok(Value::Array(list))
    }

    // ---- changes ----------------------------------------------------------------------------------------------

    /// `reorderWindowTabs`: put one window's tabs in `order`; other windows' tabs keep their slots.
    pub(super) async fn reorder_window_tabs(&self, win: i64, order: &[String]) -> R<bool> {
        let reordered = self.with(|pool| {
            let mine: Vec<usize> = pool
                .entries
                .iter()
                .enumerate()
                .filter(|(_, entry)| entry.win_id == win)
                .map(|(at, _)| at)
                .collect();
            let sorted: Vec<&String> = order
                .iter()
                .filter(|id| mine.iter().any(|at| pool.entries[*at].tab_id == **id))
                .collect();
            let unique: HashSet<&&String> = sorted.iter().collect();
            if sorted.len() != mine.len() || unique.len() != mine.len() {
                return false;
            }
            let mut taken: Vec<Option<Entry>> = pool.entries.drain(..).map(Some).collect();
            let mut mine_sorted: Vec<Entry> = Vec::new();
            for id in &sorted {
                let at = taken.iter().position(|slot| {
                    slot.as_ref()
                        .is_some_and(|entry| entry.tab_id == **id && entry.win_id == win)
                });
                if let Some(entry) = at.and_then(|at| taken[at].take()) {
                    mine_sorted.push(entry);
                }
            }
            let mut sorted_iter = mine_sorted.into_iter();
            let slots: Vec<usize> = mine;
            let mut rebuilt: Vec<Entry> = Vec::new();
            let mut placeholders: Vec<Option<Entry>> = Vec::new();
            for (at, slot) in taken.into_iter().enumerate() {
                if slots.contains(&at) {
                    placeholders.push(sorted_iter.next());
                } else {
                    placeholders.push(slot);
                }
            }
            rebuilt.extend(placeholders.into_iter().flatten());
            pool.entries = rebuilt;
            true
        });
        if !reordered {
            return Ok(false);
        }
        self.notify_window_tabs_changed(win).await?;
        Ok(true)
    }

    pub(super) async fn note_stopped(&self, tab: &str) -> R<()> {
        let found = self.with(|pool| {
            pool.entry_mut(tab).map(|entry| {
                entry.tracking.stopped = true;
                entry.stop_quota_retry()
            })
        });
        if found == Some(true) {
            return self.quota_idle(tab).await;
        }
        if found.is_some() {
            self.on_running_change().await?;
        }
        Ok(())
    }

    /// What the person typed (main's `TYPED_COMMANDS`) makes a new session one. A shell or eval line starts no agent
    /// turn, so `agent_start` never clears the start tab's mark: it goes here too, or the window's housekeeping closes
    /// the tab (and a host tool call its omp still waits on) once another tab opens.
    pub(super) async fn note_unstarted(&self, tab: &str, unstarted: bool) -> R<()> {
        let win = self.with(|pool| {
            let entry = pool.entry_mut(tab)?;
            let placeholder = entry.placeholder && unstarted;
            if entry.unstarted == unstarted && entry.placeholder == placeholder {
                return None;
            }
            entry.unstarted = unstarted;
            entry.placeholder = placeholder;
            Some(entry.win_id)
        });
        let Some(win) = win else {
            return Ok(());
        };
        self.forward_status(tab).await?;
        self.notify_window_tabs_changed(win).await
    }

    pub(super) async fn note_counter(&self, tab: &str, touched: bool) -> R<()> {
        let found = self.with(|pool| {
            pool.entry_mut(tab).map(|entry| {
                if touched {
                    entry.touched += 1;
                } else {
                    entry.prompted += 1;
                }
                entry.supersede_quota()
            })
        });
        if let Some(Some(queue)) = found {
            return self.finish_superseded(tab, queue).await;
        }
        if found.is_some() {
            self.on_running_change().await?;
        }
        Ok(())
    }

    /// `noteSignIn`: a provider sign-in (`login`) started on, or answered from, this tab.
    pub(super) fn note_sign_in(
        &self,
        tab: &str,
        active: bool,
        login: Option<(String, Option<String>)>,
    ) {
        let ended = self.with(|pool| {
            let entry = pool.entry_mut(tab)?;
            entry.sign_ins = (entry.sign_ins + if active { 1 } else { -1 }).max(0);
            if let Some((provider, _)) = &login {
                if active {
                    entry.sign_in_providers.push(provider.clone());
                } else if let Some(at) =
                    entry.sign_in_providers.iter().position(|id| id == provider)
                {
                    entry.sign_in_providers.remove(at);
                }
            }
            Some(())
        });
        if ended.is_some() && !active {
            let provider = login.as_ref().map(|(provider, _)| provider.clone());
            let error = login.and_then(|(_, error)| error);
            self.sign_in_ended(tab, provider, Some(error));
        }
    }

    /// Marks a window's or a phone page's `login` on its tab, so a page that reloads takes the sign-in's panel over.
    /// None when the tab is gone; a tab signs in to one provider at a time.
    fn begin_sign_in(
        &self,
        win: i64,
        tab: Option<&str>,
        provider: &str,
    ) -> Option<Result<String, Fault>> {
        let tab = self
            .with(|pool| Ctx::entry_for_window(pool, win, tab).map(|entry| entry.tab_id.clone()))?;
        if self.sign_in_active(&tab) {
            return Some(Err(sign_in_busy()));
        }
        self.note_sign_in(&tab, true, Some((provider.to_owned(), None)));
        Some(Ok(tab))
    }

    pub(super) fn sign_in_active(&self, tab: &str) -> bool {
        self.with(|pool| pool.entry(tab).is_some_and(Entry::signin_active))
    }

    /// Show or clear the tab's "waiting for the internet connection" state.
    pub(super) async fn set_awaiting_connection(&self, tab: &str, awaiting: bool) -> R<()> {
        let views = self.with(|pool| {
            let entry = pool.entry_mut(tab)?;
            if entry.awaiting_connection == awaiting {
                return None;
            }
            entry.awaiting_connection = awaiting;
            Some(entry.device_views.clone())
        });
        let Some(views) = views else {
            return Ok(());
        };
        self.forward_status(tab).await?;
        // The devices viewing the tab show this computer's wait too, and their Cancel comes back.
        for view in views {
            self.push(&json!({"k": "emitView", "tab": tab, "view": view, "event": "awaitingConnection", "arg": awaiting}));
        }
        Ok(())
    }

    pub(super) async fn set_resuming(&self, tab: &str, resuming: bool) -> R<()> {
        let changed = self.with(|pool| {
            let entry = pool.entry_mut(tab)?;
            if entry.resuming == resuming {
                return None;
            }
            entry.resuming = resuming;
            Some(())
        });
        if changed.is_some() {
            self.forward_status(tab).await?;
        }
        Ok(())
    }

    /// The tab's cut-off row (TurnResume's offer), or a paired host's for a tab this one views (`listen`): the devices
    /// viewing the tab show it too, and their Continue and Dismiss come back.
    pub(super) async fn set_cut_off(&self, tab: &str, cut_off: Option<String>) -> R<()> {
        let views = self.with(|pool| {
            let entry = pool.entry_mut(tab)?;
            if entry.cut_off == cut_off {
                return None;
            }
            entry.cut_off = cut_off.clone();
            Some(entry.device_views.clone())
        });
        let Some(views) = views else {
            return Ok(());
        };
        self.forward_status(tab).await?;
        for view in views {
            self.push(&json!({"k": "emitView", "tab": tab, "view": view, "event": "cutOff", "arg": cut_off}));
        }
        Ok(())
    }

    /// Which tab a relaunch continues first: 0 the window's focused tab, 1 another pane of its split, 2 the rest.
    pub(super) fn resume_rank(&self, tab: &str) -> i64 {
        self.with(|pool| {
            let Some(entry) = pool.entry(tab) else {
                return 2;
            };
            if pool.active_by_window.get(&entry.win_id).map(String::as_str) == Some(tab) {
                return 0;
            }
            if pool
                .visible_by_window
                .get(&entry.win_id)
                .is_some_and(|visible| visible.iter().any(|id| id == tab))
            {
                1
            } else {
                2
            }
        })
    }

    /// Show (or with `None` clear) the tab's scheduled retry.
    pub(super) async fn set_scheduled_retry(&self, tab: &str, retry: Option<Value>) -> R<()> {
        let views = self.with(|pool| {
            let entry = pool.entry_mut(tab)?;
            match &retry {
                None => {
                    entry.scheduled_retry.as_ref()?;
                    entry.scheduled_retry = None;
                }
                Some(retry) => entry.scheduled_retry = Some(retry.clone()),
            }
            Some((entry.device_views.clone(), entry.scheduled_retry.clone()))
        });
        let Some((views, current)) = views else {
            return Ok(());
        };
        self.forward_status(tab).await?;
        for view in views {
            self.push(&json!({"k": "emitView", "tab": tab, "view": view, "event": "scheduledRetry", "arg": current}));
        }
        Ok(())
    }

    pub(super) async fn start_tab(&self, tab: &str) -> R<bool> {
        if !self.with(|pool| pool.has(tab)) {
            return Ok(false);
        }
        self.ensure_started(tab).await?;
        let blocked = self.with(|pool| pool.entry(tab).is_some_and(Entry::needs_account));
        Ok(!blocked)
    }

    /// Close the tabs on `device` that a relaunch restored and nobody has shown since whose folder is in `folders`.
    pub(super) async fn close_asleep_tabs_in(
        &self,
        device: Option<&str>,
        folders: &[String],
    ) -> R<Value> {
        let candidates: Vec<String> = self.with(|pool| {
            pool.entries
                .iter()
                .filter(|entry| entry.device.as_deref() == device && !entry.hosted_view)
                .map(|entry| entry.tab_id.clone())
                .collect()
        });
        let facts = self.facts(&candidates).await?;
        let asleep: Vec<String> = candidates
            .into_iter()
            .filter(|tab| {
                facts[tab.as_str()]["status"].as_str() == Some("asleep")
                    && facts[tab.as_str()]["cwd"]
                        .as_str()
                        .is_some_and(|cwd| folders.iter().any(|f| f == cwd))
            })
            .collect();
        self.close_finished(&asleep).await?;
        Ok(json!(asleep))
    }

    pub(super) fn device_session_files(&self, device: &str) -> Value {
        self.with(|pool| {
            let mut files: Vec<String> = Vec::new();
            for entry in &pool.entries {
                if entry.device.as_deref() == Some(device)
                    && !entry.hosted_view
                    && let Some(file) = entry.session_file.as_ref().filter(|file| !file.is_empty())
                    && !files.contains(file)
                {
                    files.push(file.clone());
                }
            }
            json!(files)
        })
    }

    pub(super) async fn close_host_deleted_sessions(
        &self,
        device: &str,
        paths: &[String],
        backend: Option<crate::agent::BackendId>,
    ) -> R<Value> {
        for path in paths {
            crate::sessions::deleted::add_of(path, Some(device), backend);
        }
        let held: Vec<String> = self.with(|pool| {
            pool.entries
                .iter()
                .filter(|entry| {
                    entry.device.as_deref() == Some(device)
                        && !entry.hosted_view
                        && entry
                            .session_file
                            .as_ref()
                            .is_some_and(|file| paths.contains(file))
                })
                .map(|entry| entry.tab_id.clone())
                .collect()
        });
        self.close_finished(&held).await?;
        Ok(json!(held))
    }

    pub(super) async fn set_tab_task(&self, tab: &str, task: &str) -> R<()> {
        let changed = self.with(|pool| {
            let entry = pool.entry_mut(tab)?;
            if entry.task.as_deref() == Some(task) {
                return None;
            }
            entry.task = Some(task.to_string());
            Some(())
        });
        if changed.is_some() {
            self.forward_status(tab).await?;
        }
        Ok(())
    }

    /// Record that `opener`'s agent opened `tab`: the windows nest the session under its opener.
    pub(super) async fn set_tab_opener(&self, tab: &str, opener: Option<&str>) -> R<()> {
        let win = self.with(|pool| match opener {
            Some(parent) => pool.bind_opener(tab, parent),
            None => {
                let child = pool.entry_mut(tab)?;
                child.opened_by = None;
                child.opened_by_session = None;
                child.opened_by_device = None;
                Some(child.win_id)
            }
        });
        let Some(win) = win else {
            return Ok(());
        };
        self.push_opener(tab);
        self.forward_status(tab).await?;
        self.notify_window_tabs_changed(win).await
    }

    /// A local tab whose saved opener no tab holds any more (its bot's chat went on in a new conversation before this
    /// launch, or closed) names `opener`'s session instead, as `rebind_children` moves it: only the saved session, so
    /// the tab stays one a relaunch restored (`parentKnown` is this launch's `opened_by` alone). Agent control asks it
    /// for a bot's worker its own records place (`Runtime::recover_openers`). Nothing for a tab that has a live
    /// opener, or for a paired or viewed tab on either side.
    pub(super) async fn rebind_tab_opener(&self, tab: &str, opener: &str) -> R<()> {
        let win = self.with(|pool| {
            let parent = pool
                .entry(opener)
                .filter(|parent| parent.device.is_none() && !parent.hosted_view)?;
            let file = parent
                .session_file
                .clone()
                .filter(|file| !file.is_empty())?;
            let live_opener = pool
                .entry(tab)?
                .opened_by
                .as_deref()
                .is_some_and(|id| id != opener && pool.entry(id).is_some());
            let child = pool.entry_mut(tab)?;
            if tab == opener
                || live_opener
                || child.device.is_some()
                || child.hosted_view
                || child.session_file.as_ref() == Some(&file)
                || (child.opened_by_session.as_ref() == Some(&file)
                    && child.opened_by_device.is_none())
            {
                return None;
            }
            child.opened_by_session = Some(file);
            child.opened_by_device = None;
            Some(child.win_id)
        });
        let Some(win) = win else {
            return Ok(());
        };
        self.push_opener(tab);
        self.forward_status(tab).await?;
        self.notify_window_tabs_changed(win).await
    }

    /// Main keeps who opened a tab for a new core's seed (`SidecarPool.#reseed`), as it keeps its file: told on each
    /// change, since a lost pool takes it along and the next layout saved would forget it.
    pub(super) fn push_opener(&self, tab: &str) {
        let item = self.with(|pool| {
            pool.entry(tab).map(|entry| {
                json!({"k": "opener", "tab": tab, "openedBy": entry.opened_by,
                       "openedBySession": entry.opened_by_session, "openedByDevice": entry.opened_by_device,
                       "agentOpened": entry.agent_opened, "background": entry.background})
            })
        });
        if let Some(item) = item {
            self.push(&item);
        }
    }

    pub(super) async fn bind_worktree(
        &self,
        tab: &str,
        worktree: Value,
        owns_worktree: bool,
    ) -> R<bool> {
        let win = self.with(|pool| {
            let entry = pool.entry_mut(tab)?;
            entry.worktree = Some(worktree);
            entry.owns_worktree = owns_worktree;
            Some(entry.win_id)
        });
        let Some(win) = win else {
            return Ok(false);
        };
        self.forward_status(tab).await?;
        self.notify_window_tabs_changed(win).await?;
        Ok(true)
    }

    /// Only a successful removal changes the owner's layout.
    pub(super) async fn release_tab(
        &self,
        tab: &str,
        expected: Option<AutoCloseTurn>,
        unless_dirty: Option<&FileEditGuard>,
        reject_if_busy: bool,
        unviewed: bool,
    ) -> R<bool> {
        let Some(win) = self
            .release_entry(tab, expected, unless_dirty, reject_if_busy, unviewed, None)
            .await?
        else {
            return Ok(false);
        };
        self.notify_window_tabs_changed(win).await?;
        Ok(true)
    }

    /// `setTabView`: atomically focus one tab and wire full streams for every visible tab (a split's sessions).
    pub(super) async fn set_tab_view(
        &self,
        win: i64,
        focused: &str,
        visible: &[String],
        split: &Value,
        remembered: Option<&Value>,
    ) -> R<bool> {
        let mut ids: Vec<String> = Vec::new();
        for id in visible {
            if !ids.contains(id) {
                ids.push(id.clone());
            }
        }
        if ids.is_empty() || ids.len() > MAX_SPLIT_LEAVES || !ids.iter().any(|id| id == focused) {
            return Ok(false);
        }
        let truthy_split = !split.is_null() && split.as_bool() != Some(false);
        let parsed = if truthy_split {
            as_split_layout(read_split_node(split, 0))
        } else {
            None
        };
        if truthy_split {
            let Some(parsed) = &parsed else {
                return Ok(false);
            };
            let parsed_ids = parsed.tab_ids();
            if parsed_ids.len() != ids.len() || !parsed_ids.iter().all(|id| ids.contains(id)) {
                return Ok(false);
            }
        }
        let accepted = self.with(|pool| {
            for id in &ids {
                if !pool.entry(id).is_some_and(|entry| entry.shown_in(win)) {
                    return false;
                }
            }
            pool.active_by_window.insert(win, focused.to_string());
            pool.visible_by_window.insert(win, ids.clone());
            match &parsed {
                Some(parsed) => pool.split_by_window.insert(win, parsed.clone()),
                None => {
                    pool.split_by_window.remove(&win);
                }
            }
            // Remembered splits never share a session with what is on screen; a plain focus switch (no list sent)
            // keeps the others as they were.
            let value = match remembered {
                Some(list) => list.clone(),
                None => Value::Array(
                    pool.remembered_by_window
                        .get(&win)
                        .map(|splits| splits.iter().map(|split| split.to_value()).collect())
                        .unwrap_or_default(),
                ),
            };
            let mut claimed: HashSet<String> = ids.iter().cloned().collect();
            let kept = read_remembered_splits(
                &value,
                &mut |tab| {
                    pool.entry(tab)
                        .filter(|entry| entry.shown_in(win))
                        .map(|entry| entry.tab_id.clone())
                },
                &mut claimed,
            );
            if kept.is_empty() {
                pool.remembered_by_window.remove(&win);
            } else {
                pool.remembered_by_window.insert(win, kept);
            }
            true
        });
        if !accepted {
            return Ok(false);
        }
        self.sync_full_wiring(win).await?;
        self.notify_window_tabs_changed(win).await?;
        Ok(true)
    }

    /// `restartOnNewOmp`: every local tab moves to the new omp (`rules::omp_restart_decision`); idle tabs restart now on
    /// their session file, a tab in a turn when it ends. Returns how many tabs still wait.
    pub(super) async fn restart_on_new_omp(&self) -> R<usize> {
        super::model_catalog::omp_updated();
        let tabs: Vec<String> = self.with(|pool| {
            pool.entries
                .iter()
                .filter(|entry| entry.device.is_none() && !entry.hosted_view)
                .map(|entry| entry.tab_id.clone())
                .collect()
        });
        let mut waiting = 0;
        for tab in tabs {
            let Some(busy) = self.with(|pool| pool.entry(&tab).map(Entry::busy)) else {
                continue;
            };
            // Main holds the sidecar (its status) and turn resume (whether the relaunch continuation is owed).
            let facts = self.ask("restartFacts", json!({"tab": tab})).await?;
            let Some(status) = facts["status"].as_str() else {
                continue;
            };
            match super::rules::omp_restart_decision(status, busy, facts["resuming"] == true) {
                OmpRestart::Skip => continue,
                OmpRestart::Wait => {
                    self.with(|pool| {
                        if let Some(entry) = pool.entry_mut(&tab) {
                            entry.omp_restart_pending = true;
                        }
                    });
                    waiting += 1;
                }
                OmpRestart::Restart => {
                    let file = self.with(|pool| {
                        pool.entry_mut(&tab).and_then(|entry| {
                            entry.omp_restart_pending = false;
                            entry.session_file.clone()
                        })
                    });
                    self.start_or_restart(&tab, "restart", file).await?;
                }
            }
        }
        Ok(waiting)
    }

    /// `applyExtensionUpdate`: idle ready tabs apply it now, a tab in a turn when it ends; how many still wait.
    pub(super) async fn apply_extension_update(&self, plan: &Value) -> R<usize> {
        let tabs: Vec<String> = self.with(|pool| {
            pool.entries
                .iter()
                .filter(|entry| entry.device.is_none() && !entry.hosted_view)
                .map(|entry| entry.tab_id.clone())
                .collect()
        });
        let mut waiting = 0;
        for tab in tabs {
            let Some((busy, seq)) =
                self.with(|pool| pool.entry(&tab).map(|entry| (entry.busy(), entry.seq)))
            else {
                continue;
            };
            // Main holds the sidecar (its status); the rule is `rules::extension_apply_decision`.
            let facts = self.ask("restartFacts", json!({"tab": tab})).await?;
            let Some(status) = facts["status"].as_str() else {
                continue;
            };
            match super::rules::extension_apply_decision(status, busy) {
                ExtensionApply::Skip => continue,
                ExtensionApply::Wait => {
                    self.with(|pool| {
                        if let Some(entry) = pool.entry_mut(&tab) {
                            let merged = match &entry.extension_pending {
                                Some(pending) => crate::ext::plan::merge(pending, plan),
                                None => plan.clone(),
                            };
                            entry.extension_pending = Some(merged);
                        }
                    });
                    waiting += 1;
                }
                ExtensionApply::Now => self.apply_extension_plan(&tab, seq, plan).await?,
            }
        }
        Ok(waiting)
    }

    /// `workspaceDirs`: every local tab's working directory, distinct, in order (asleep tabs included).
    pub(super) async fn workspace_dirs(&self) -> R<Value> {
        let tabs: Vec<String> = self.with(|pool| {
            pool.entries
                .iter()
                .filter(|entry| entry.device.is_none() && !entry.hosted_view)
                .map(|entry| entry.tab_id.clone())
                .collect()
        });
        let facts = self.location_facts(&tabs).await?;
        let mut dirs: Vec<String> = Vec::new();
        for tab in &tabs {
            if let Some(cwd) = facts[tab.as_str()]["cwd"].as_str()
                && !dirs.iter().any(|dir| dir == cwd)
            {
                dirs.push(cwd.to_string());
            }
        }
        Ok(json!(dirs))
    }

    /// `disposeAll`: every sidecar is let go of and the pool's maps are cleared (what the TypeScript cleared: the open
    /// request bodies, the answered-while-on-its-way set and the closers stay as they were).
    pub(super) async fn dispose_all(&self) -> R<()> {
        let tabs: Vec<String> = self.with(|pool| {
            pool.entries
                .iter()
                .map(|entry| entry.tab_id.clone())
                .collect()
        });
        let released = self.ask("disposeSidecars", json!({"tabs": tabs})).await;
        let stops: std::collections::HashMap<_, _> = released
            .as_ref()
            .ok()
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|stop| Some((stop["tab"].as_str()?, stop)))
            .collect();
        let logged = self.with(|pool| {
            let logged: Vec<_> = pool
                .entries
                .iter()
                .filter_map(|entry| self.log_questions_of(pool, entry.seq))
                .collect();
            for mut entry in pool.entries.drain(..) {
                let stop = stops
                    .get(entry.tab_id.as_str())
                    .copied()
                    .unwrap_or(&Value::Null);
                self.dispose_lane(&mut entry, released.as_ref().ok().map(|_| stop));
            }
            pool.active_by_window.clear();
            pool.visible_by_window.clear();
            pool.split_by_window.clear();
            pool.remembered_by_window.clear();
            pool.session_owners.clear();
            pool.request_owners.clear();
            pool.answered.clear();
            pool.routed.clear();
            pool.restoring.clear();
            logged
        });
        for saved in logged {
            let _ = saved.await;
        }
        released.map(|_| ())
    }

    // ---- devices' views of a tab ----------------------------------------------------------------------------------

    /// `viewForDevice`'s test: the tab of a window of this computer that holds `path` (not a hosted view's, not a host's).
    pub(super) fn view_target(&self, path: &str) -> Value {
        self.with(|pool| {
            let entry = pool
                .find_owner(None, path)
                .and_then(|(_, owner)| pool.entry(&owner.tab_id))
                .filter(|entry| !entry.hosted_view && entry.device.is_none());
            opt(entry.map(|entry| entry.tab_id.clone()))
        })
    }

    pub(super) async fn device_view_added(&self, tab: &str, view: u64) -> R<()> {
        let known = self.with(|pool| {
            pool.entry_mut(tab).map(|entry| {
                if !entry.device_views.contains(&view) {
                    entry.device_views.push(view);
                }
            })
        });
        if known.is_some() {
            super::session_prefs::shown_changed(self, tab);
            self.send_tab_lists(tab).await?;
        }
        Ok(())
    }

    /// A device's view left the tab (`leave`): its level no longer counts, and the windows hear the count changed.
    pub(super) async fn device_view_left(&self, tab: &str, view: u64) -> R<()> {
        let live = self.with(|pool| {
            let entry = pool.entry_any_mut(tab)?;
            entry.device_views.retain(|candidate| *candidate != view);
            Some(pool.live(entry_seq(pool, tab)))
        });
        let Some(live) = live else {
            return Ok(());
        };
        self.forget_subagent_level(tab, LevelKey::View(view))
            .await?;
        if live {
            super::session_prefs::shown_changed(self, tab);
            self.send_tab_lists(tab).await?;
        }
        Ok(())
    }

    /// What a device's view of the tab is told as it joins: the asks open now, the session's meta and the run.
    pub(super) fn device_snapshot(&self, tab: &str) -> Value {
        self.with(|pool| {
            let now = pool.clock();
            let Some(entry) = pool.entry_any(tab) else {
                return Value::Null;
            };
            let mut snapshot = Map::new();
            let mut asks: Vec<Value> = pool
                .request_owners
                .iter()
                .filter(|(id, owner)| **owner == entry.seq && !pool.routed.contains_key(*id))
                .filter_map(|(id, _)| pool.request_bodies.get(id).map(|held| held.request.clone()))
                .collect();
            for (id, route) in &pool.routed {
                if matches!(route, super::state::Routed::Escalated(chat) if chat == tab)
                    && !pool.answering.contains(id)
                    && let Some((mut frame, _)) = Self::escalated_frame(pool, id, tab)
                {
                    asks.push(frame["request"].take());
                }
            }
            snapshot.insert("asks".into(), Value::Array(asks));
            if let Some(id) = &entry.session_id {
                snapshot.insert("sessionId".into(), Value::from(id.clone()));
            }
            if let Some(title) = entry
                .title
                .clone()
                .flatten()
                .filter(|title| !title.is_empty())
            {
                snapshot.insert("title".into(), Value::from(title));
            }
            if let Some(title) = entry
                .auto_title
                .clone()
                .flatten()
                .filter(|title| !title.is_empty())
            {
                snapshot.insert("autoTitle".into(), Value::from(title));
            }
            if entry.awaiting_connection {
                snapshot.insert("awaitingConnection".into(), Value::from(true));
            }
            if let Some(retry) = &entry.scheduled_retry {
                snapshot.insert("scheduledRetry".into(), retry.clone());
            }
            if let Some(cut_off) = &entry.cut_off {
                snapshot.insert("cutOff".into(), Value::from(cut_off.clone()));
            }
            snapshot.insert("run".into(), entry.tracking.run.reading(now));
            Value::Object(snapshot)
        })
    }

    /// `#answerFromDevice`: a device's side-channel frame for a window's tab it views. The first answer to an ask
    /// wins: the windows' cards close as answered elsewhere, and their later answer is refused.
    pub(super) async fn answer_from_device(&self, tab: &str, frame: &Value, from: u64) -> R<()> {
        let mut frame = frame.clone();
        let actor = super::question_log::from_device(&mut frame);
        let frame = &frame;
        let id = (frame["type"] == "extension_ui_response")
            .then(|| frame["id"].as_str().map(str::to_string))
            .flatten();
        if let Some(id) = &id {
            if let Some(source) = id.strip_prefix(super::routes::ESCALATED_PREFIX) {
                let target = self.with(|pool| {
                    if !matches!(pool.routed.get(source), Some(super::state::Routed::Escalated(chat)) if chat == tab)
                        || !pool.entry(tab).is_some_and(|entry| entry.device_views.contains(&from))
                    {
                        return None;
                    }
                    let seq = *pool.request_owners.get(&source.to_owned())?;
                    let worker = pool.by_seq(seq)?.tab_id.clone();
                    pool.answering.insert(source.to_owned()).then_some((worker, seq))
                });
                let Some((worker, seq)) = target else {
                    return Err(fault("already_answered", "This card is no longer open"));
                };
                let mut frame = frame.clone();
                frame["id"] = json!(source);
                let sent = self
                    .ask("sideChannel", json!({"tab": worker, "frame": frame}))
                    .await;
                self.with(|pool| pool.answering.remove(source));
                sent?;
                return self
                    .route_answered(seq, source, &frame, None, false, "submitted", actor)
                    .await;
            }
            if self.with(|pool| pool.routed.contains_key(id)) {
                return Err(fault(
                    "being_answered",
                    "This question is held by its routing bot",
                ));
            }
        }
        // A question an agent's answer holds takes no answer from a device viewing the tab either.
        if let Some(id) = &id {
            self.guard_ask(id, None)?;
        }
        let seq = self.with(|pool| {
            let entry = pool.entry_any(tab)?;
            let seq = entry.seq;
            if let Some(id) = &id
                && pool
                    .answered
                    .get(id)
                    .is_some_and(|answered| answered.seq == seq)
            {
                return Some(Err(fault(
                    "already_answered",
                    "Another window already answered this request",
                )));
            }
            Some(Ok(seq))
        });
        let Some(seq) = seq else {
            return Ok(());
        };
        let seq = seq?;
        self.ask("sideChannel", json!({"tab": tab, "frame": frame}))
            .await?;
        let Some(id) = id else {
            return Ok(());
        };
        if !self.take_answer(seq, &id, frame, actor) {
            return Ok(());
        }
        self.announce_ask_closed(tab, &id).await?;
        self.on_running_change().await?;
        // No window answered it: every window's later answer is refused.
        self.with(|pool| pool.remember_answered(&id, seq, None));
        self.send_answered_elsewhere(seq, &id, None, Some(from));
        Ok(())
    }

    /// The initial facts of a layout restore are read here from the saved descriptor (`restoreLayout`).
    pub(super) async fn restore_layout(&self, win: i64, layout: &Value) -> R<usize> {
        self.restore_window(win, layout, false).await
    }

    pub(super) async fn restore_window(
        &self,
        win: i64,
        layout: &Value,
        recovering: bool,
    ) -> R<usize> {
        self.with(|pool| pool.restoring.insert(win));
        let result = self.restore_tabs(win, layout, recovering).await;
        self.with(|pool| pool.restoring.remove(&win));
        let restored = result?;
        self.notify_window_tabs_changed(win).await?;
        Ok(restored)
    }

    pub(super) async fn restore_tabs(
        &self,
        win: i64,
        layout: &Value,
        recovering: bool,
    ) -> R<usize> {
        let tabs = layout["tabs"].as_array().cloned().unwrap_or_default();
        let active_index = layout["activeIndex"].as_i64();
        let mut restored_count = 0;
        let mut first: Option<String> = None;
        let mut active: Option<String> = None;
        let mut restored_ids: Vec<Option<String>> = vec![None; tabs.len()];
        for (index, tab) in tabs.iter().enumerate() {
            // One session, one tab: a session another window already holds gets no second tab, which would put a
            // second omp on its file. A paired device's window views that tab again; a second desktop window leaves it.
            let path = tab["sessionPath"].as_str().filter(|path| !path.is_empty());
            let device = tab["device"].as_str().filter(|device| !device.is_empty());
            let owner: Option<Owner> = path.and_then(|path| {
                self.with(|pool| {
                    pool.find_owner(device, path)
                        .map(|(_, owner)| owner.clone())
                })
            });
            let mut tab_id: Option<String> = None;
            if let Some(owner) = owner {
                let (_, web) = self.window_facts(win).await?;
                if web && self.attach_viewer(win, &owner.tab_id).await? {
                    tab_id = Some(owner.tab_id.clone());
                }
            } else {
                let live = tab["liveId"]
                    .as_str()
                    .filter(|id| recovering && device.is_none() && !id.is_empty());
                let fresh = self.with(|pool| match live {
                    Some(id) if !pool.has(id) => id.to_owned(),
                    _ => pool.mint_tab_id(),
                });
                let (created, _) = self
                    .acquire(
                        super::windows::Acquire {
                            cwd: tab["cwd"].as_str().unwrap_or("").to_string(),
                            win,
                            tab: fresh.clone(),
                            session_path: path.map(str::to_string),
                            kind: tab["kind"].as_str().unwrap_or("agent").to_string(),
                            worktree: None,
                            fresh: path.is_none(),
                            placeholder: tab["placeholder"].as_bool() == Some(true),
                            defer_start: live.is_none() || tab["started"] != true,
                            title: tab["title"].as_str().map(str::to_string),
                            device: device.map(str::to_string),
                            task: None,
                            opener: live
                                .and_then(|_| tab["liveOpener"].as_str())
                                .map(str::to_owned),
                            agent_opened: tab["agentOpened"].as_bool() == Some(true),
                            background: tab["background"] == true,
                            remote_parent: false,
                            former_ids: None,
                            omp_sign_in: false,
                            backend_preflight: false,
                            backend: tab.get("backend").filter(|v| !v.is_null()).and_then(|v| {
                                serde_json::from_value::<crate::agent::BackendId>(v.clone()).ok()
                            }),
                            account_id: tab
                                .get("accountId")
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                                .map(str::to_string),
                            model_id: super::selection::saved_model(tab),
                            sub_provider: tab
                                .get("subProvider")
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                                .map(str::to_string),
                            resume_handle: tab
                                .get("resumeHandle")
                                .filter(|v| !v.is_null())
                                .and_then(|v| {
                                    serde_json::from_value::<crate::agent::ResumeHandle>(v.clone())
                                        .ok()
                                }),
                            bot_chat: None,
                            worker_route: None,
                            role: tab
                                .get("role")
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                                .map(str::to_string),
                        },
                        Some(tab),
                    )
                    .await?;
                if created {
                    tab_id = Some(fresh.clone());
                }
            }
            let Some(tab_id) = tab_id else {
                continue;
            };
            restored_count += 1;
            restored_ids[index] = Some(tab_id.clone());
            if first.is_none() && tab["background"] != true && tab["agentOpened"] != true {
                first = Some(tab_id.clone());
            }
            if active_index == i64::try_from(index).ok() {
                active = Some(tab_id);
            }
        }
        let Some(active_tab) = active.or(first) else {
            return Ok(restored_count);
        };
        let split_value = layout.get("split").filter(|split| !split.is_null());
        let restored = split_value.and_then(|split| {
            super::split::map_split_leaves(&raw_node(split), &mut |index| {
                restored_ids.get(js_index(index)?).and_then(|id| id.clone())
            })
        });
        let split = as_split_layout(restored.clone());
        let ids: Vec<String> = match &restored {
            Some(restored) => split_tab_ids(restored),
            None => vec![active_tab.clone()],
        };
        let focused = if ids.contains(&active_tab) {
            active_tab.clone()
        } else {
            ids.first().cloned().unwrap_or(active_tab.clone())
        };
        let layout_splits = layout.get("splits").cloned().unwrap_or(Value::Null);
        let mut claimed: HashSet<String> = ids.iter().cloned().collect();
        let remembered = read_remembered_splits(
            &layout_splits,
            &mut |index| restored_ids.get(js_index(index)?).and_then(|id| id.clone()),
            &mut claimed,
        );
        let remembered_value =
            Value::Array(remembered.iter().map(|split| split.to_value()).collect());
        let split_arg = split.map_or(Value::Null, |split| split.to_value());
        self.set_tab_view(win, &focused, &ids, &split_arg, Some(&remembered_value))
            .await?;
        Ok(restored_count)
    }
}

fn entry_seq(pool: &Pool, tab: &str) -> u64 {
    pool.entry_any(tab).map_or(0, |entry| entry.seq)
}

/// `Number(index)` as an array index: a non-negative whole number.
pub(super) fn js_index(index: &str) -> Option<usize> {
    let text = index.trim();
    if text.is_empty() {
        return Some(0);
    }
    let number: f64 = text.parse().ok()?;
    (number >= 0.0 && number.fract() == 0.0 && number < 4_294_967_295.0).then_some(number as usize)
}

/// A stored split as written (ratios as they are: the saved layout was validated when it was read).
pub(super) fn raw_node(value: &Value) -> SplitNode {
    use super::split::{Axis, SplitLayout};
    if let Some(tab_id) = value["tabId"].as_str() {
        return SplitNode::Leaf(super::split::SplitLeaf {
            tab_id: tab_id.to_string(),
            view: value["view"].as_str().map(str::to_string),
        });
    }
    SplitNode::Split(Box::new(SplitLayout {
        axis: if value["axis"] == "columns" {
            Axis::Columns
        } else {
            Axis::Rows
        },
        ratio: value["ratio"].as_f64().unwrap_or(0.5),
        first: raw_node(&value["first"]),
        second: raw_node(&value["second"]),
    }))
}

impl Ctx {
    /// A new core's pool is seeded with the tabs main still holds handles for (the old core was lost): each is an
    /// entry as a deferred acquire makes it, from the facts the handle can say (`SidecarPool.#reseed` lists what is
    /// lost with the old pool: run state, titles, asks, viewers, splits; the session file survives).
    pub(super) fn seed(&self, tabs: &[Value]) {
        for tab in tabs {
            let (Some(id), Some(win)) = (tab["tab"].as_str(), tab["win"].as_i64()) else {
                continue;
            };
            let model_id = super::selection::saved_model(tab);
            let seq = self.with(|pool| {
                let seq = pool.next_seq();
                let mut entry = Entry::new(
                    seq,
                    id.to_string(),
                    win,
                    tab["kind"].as_str().unwrap_or("agent").to_string(),
                    tab["status"].as_str().unwrap_or("asleep").to_string(),
                );
                if tab["openingRemote"] == true {
                    entry.remote_handle = Some(tokio::sync::watch::Sender::new(None));
                }
                entry.owns_worktree = tab["ownsWorktree"] == true;
                entry.worktree = super::layout::parse_worktree(tab.get("worktree"));
                entry.device = tab["device"].as_str().map(str::to_string);
                entry.backend = tab.get("backend").filter(|v| !v.is_null()).and_then(|v| {
                    serde_json::from_value::<crate::agent::BackendId>(v.clone()).ok()
                });
                entry.account_id = tab
                    .get("accountId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                entry.model_id = model_id;
                entry.sub_provider = tab
                    .get("subProvider")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                entry.resume_handle =
                    tab.get("resumeHandle")
                        .filter(|v| !v.is_null())
                        .and_then(|v| {
                            serde_json::from_value::<crate::agent::ResumeHandle>(v.clone()).ok()
                        });
                // Who opened it, as main kept it from the `opener` items: the devices' list and the next layout nest it.
                entry.opened_by = tab["openedBy"].as_str().map(str::to_string);
                entry.opened_by_session = tab["openedBySession"].as_str().map(str::to_string);
                entry.opened_by_device = tab["openedByDevice"].as_str().map(str::to_string);
                entry.agent_opened = tab["agentOpened"].as_bool() == Some(true);
                entry.background = tab["background"] == true;
                // The file the tab held: it owns it again (F-OWN), as at its acquire. Tabs come in acquisition order.
                if let Some(file) = tab["sessionFile"].as_str().filter(|file| !file.is_empty()) {
                    if entry.device.is_none() && tab["hosted"] != true {
                        crate::agent::ipc::keep_saved_session(file.to_string());
                    }
                    entry.session_file = Some(file.to_string());
                    let key = super::state::owner_key(entry.device.as_deref(), file);
                    pool.own_session(key, id.to_string(), win);
                }
                entry.hosted_view = tab["hosted"].as_bool() == Some(true);
                entry.sync_local_status(tab);
                entry.recovering_acquire = tab["acquiring"].as_bool() == Some(true);
                // Nothing shows the host pool's tabs (#635).
                let wired: Vec<i64> = tab["full"]
                    .as_array()
                    .map(|wins| {
                        wins.iter()
                            .filter_map(Value::as_i64)
                            .filter(|win| super::peer::shows_tabs(*win))
                            .collect()
                    })
                    .unwrap_or_default();
                for &win in &wired {
                    entry.page.wired(win);
                }
                if !wired.is_empty() {
                    entry.full = Some(wired);
                }
                entry.bot_chat_id = tab["botChatId"].as_str().map(str::to_owned);
                entry.device_views = tab["views"]
                    .as_array()
                    .map(|views| views.iter().filter_map(Value::as_u64).collect())
                    .unwrap_or_default();
                // A pending acquire that never wired the window has not claimed it, especially a deferred tab.
                if super::peer::shows_tabs(win)
                    && !pool.active_by_window.contains(&win)
                    && ((!entry.recovering_acquire && !entry.opens_off_strip())
                        || entry.wired_in(win))
                {
                    pool.active_by_window.insert(win, id.to_string());
                    pool.visible_by_window.insert(win, vec![id.to_string()]);
                }
                pool.entries.push(entry);
                seq
            });
            self.when_closed(win, super::state::Closer::Entry(seq));
            self.name_lane(id, tab["lane"].as_str().map(str::to_owned));
        }
    }
}

impl crate::ipc::tabs::WindowVisibility {
    /// A document can stay visible when its native window is minimized or sent to the tray.
    /// Never infer visibility from focus: the person can see several windows at once.
    pub(crate) async fn apply(self, id: Option<u64>) -> R<Value> {
        super::on_pool(id, move |ctx| {
            Box::pin(async move {
                let ctx = ctx.ok_or_else(super::no_desktop)?;
                let win = self.win;
                let check = ctx.with(|pool| {
                    let window = pool.windows.get_mut(&win)?;
                    window.visibility_check = window.visibility_check.wrapping_add(1);
                    Some(window.visibility_check)
                });
                let Some(check) = check else {
                    return Err(fault(
                        "window_closed",
                        "The desktop window is not registered",
                    ));
                };
                let paused = if self.visible {
                    let facts = ctx.ask("window", json!({"win": win, "view": true})).await?;
                    facts["destroyed"] == true
                        || facts["visible"] == false
                        || facts["minimized"] == true
                } else {
                    true
                };
                let set_paused = |paused| {
                    ctx.with(|pool| {
                        let window = pool.windows.get_mut(&win)?;
                        if window.visibility_check != check {
                            return None;
                        }
                        let changed =
                            std::mem::replace(&mut window.streams_paused, paused) != paused;
                        // A suspended document may send nothing until it is shown. Update the
                        // shell's recovery copy before acknowledging, without saving the layout.
                        if changed && let Some(desktop) = &pool.desktop {
                            desktop.events.send(
                                "desktop.snapshot",
                                &json!({"win":win,"streamsPaused":paused}),
                            );
                        }
                        Some(changed)
                    })
                };
                let Some(changed) = set_paused(paused) else {
                    return Err(fault(
                        "stale_view",
                        "The window visibility check was superseded",
                    ));
                };
                if changed && let Err(error) = ctx.sync_full_wiring(win).await {
                    // A partial restore must be retried as a restore. A newer visibility check wins.
                    let _ = set_paused(true);
                    ctx.sync_full_wiring(win).await?;
                    return Err(error);
                }
                Ok(json!(if paused {
                    "hidden"
                } else if changed {
                    "restored"
                } else {
                    "visible"
                }))
            })
        })
        .await?
    }
}

/// [`Ctx::begin_sign_in`] on the desktop's pool, from a page command.
pub(crate) async fn begin_sign_in(
    win: i64,
    tab: Option<String>,
    provider: String,
) -> Result<Option<Result<String, Fault>>, Fault> {
    super::on_pool(None, move |ctx| {
        Box::pin(async move { ctx?.begin_sign_in(win, tab.as_deref(), &provider) })
    })
    .await
}

/// The sign-in [`begin_sign_in`] marked answered: `error` is null when it connected.
pub(crate) async fn end_sign_in(
    tab: String,
    provider: String,
    error: Option<String>,
) -> Result<(), Fault> {
    super::on_pool(None, move |ctx| {
        Box::pin(async move {
            if let Some(ctx) = ctx {
                ctx.note_sign_in(&tab, false, Some((provider, error)));
            }
        })
    })
    .await
}

pub(super) fn sign_in_busy() -> Fault {
    Fault::new(
        "login_in_progress",
        "A provider sign-in is already in progress in this tab",
    )
}

/// What a `login`'s answer says of the sign-in: None when it connected, else why not.
pub(crate) fn sign_in_error(answer: Result<&Value, &Fault>) -> Option<String> {
    match answer {
        Ok(response) if response["success"] == true => None,
        Ok(response) => Some(response["error"].as_str().unwrap_or_default().to_owned()),
        Err(fault) => Some(fault.message.to_string()),
    }
}

/// A login or logout wrote the credential store every omp here shares: each reads it again, so a new account's image
/// model turns on everywhere. An omp whose bridge is not connected yet reads it as it connects.
pub(crate) async fn credentials_changed() -> Result<(), Fault> {
    super::on_pool(None, move |ctx| {
        Box::pin(async move {
            if let Some(ctx) = ctx {
                ctx.sync_image_generation();
            }
        })
    })
    .await
}

impl Ctx {
    fn sync_image_generation(&self) {
        for (_, lane) in self.local_lanes() {
            super::spawn(async move {
                let _ = lane
                    .bridge(
                        "image_generation_sync",
                        &json!({}),
                        crate::sidecar::COMMAND_TIMEOUT,
                    )
                    .await;
            });
        }
    }
}

#[tokio::test]
async fn a_windows_sign_in_holds_its_tab_until_it_is_answered() {
    let (_profile, ctx) = super::desktop_resume::test_desktop();
    let begin = |tab, provider| ctx.begin_sign_in(6, tab, provider);
    assert!(begin(Some("gone"), "anthropic").is_none());
    // With no tab named, the window's own tab signs in.
    let tab = begin(None, "anthropic").unwrap().unwrap();
    assert_eq!(tab, "held");
    assert_eq!(
        ctx.with(|pool| pool.entry("held").unwrap().sign_in_providers.clone()),
        ["anthropic"]
    );
    let second = begin(Some("held"), "openai-codex").unwrap().unwrap_err();
    assert_eq!(second.code, "login_in_progress");
    assert_eq!(ctx.with(|pool| pool.entry("held").unwrap().sign_ins), 1);
    ctx.note_sign_in(&tab, false, Some(("anthropic".into(), None)));
    assert!(!ctx.sign_in_active("held"));
    assert!(begin(Some("held"), "openai-codex").unwrap().is_ok());
}

#[tokio::test]
async fn new_credentials_reach_every_open_omp() {
    let (_profile, ctx) = super::desktop_resume::test_desktop();
    let name = "credentials-changed";
    let (_task, mut calls) = crate::sidecar::register_test_bridge_lane(name);
    ctx.name_lane("held", Some(name.into()));
    ctx.sync_image_generation();
    crate::hub::run_here();
    let sent = tokio::time::timeout(std::time::Duration::from_secs(5), calls.recv())
        .await
        .unwrap();
    assert_eq!(sent, Some(("image_generation_sync".into(), json!({}))));
    crate::sidecar::unregister_test_lane(name);
}

#[cfg(test)]
#[tokio::test]
async fn a_summary_only_names_the_still_paired_owner_and_forgets_a_closed_view() {
    use super::{desktop_resume, peer};
    use crate::remote::devices::routes::Loopback;
    let _lock = crate::ipc::TEST_LOCK.lock().await;
    let (profile, ctx) = desktop_resume::test_desktop();
    let (events, _keep, _frames) = crate::server::Events::capture();
    let wire = Loopback::open(profile.path(), events, |_, _, _, _, _, _| unreachable!()).await;
    crate::prefs::set(
        profile.path().join("prefs.json").to_str().unwrap(),
        "remote.hostEnabled",
        json!(true),
    )
    .unwrap();
    ctx.with(|p| p.entries[0].win_id = peer::HOST);
    ctx.register_session_file("held", "/w/s.jsonl")
        .await
        .unwrap();
    peer::test_view("held", &wire.peer, "viewer", false);
    assert!(
        ctx.summary_facts("held", None)
            .await
            .unwrap()
            .get("openFor")
            .is_none()
    );
    peer::test_view("held", &wire.peer, "real", true);
    let row = ctx.summary_facts("held", None).await.unwrap();
    assert_eq!(row["openFor"], "Laptop");
    assert!(row.get("waitsForDevice").is_none());
    peer::ended("held");
    assert!(
        ctx.summary_facts("held", None)
            .await
            .unwrap()
            .get("openFor")
            .is_none()
    );
    peer::test_view("held", &wire.peer, "new", true);
    wire.revoke();
    assert!(
        ctx.summary_facts("held", None)
            .await
            .unwrap()
            .get("openFor")
            .is_none()
    );
    peer::reset();
}
