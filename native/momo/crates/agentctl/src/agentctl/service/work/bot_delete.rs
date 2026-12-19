//! The owner previews and executes the same classification on the computer that owns the bot.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::super::AgentControl;
use super::super::fail::{Fail, R, fail};
use crate::agent::{AdapterRegistry, BackendId};
use crate::agentctl::journal::bots::{BotRecord, below_bots_root, managed_bot_root_keys};
use crate::agentctl::service::host::canonical_local_path_key as path_key;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Chat,
    Prior(Option<BackendId>),
    Hosted,
    Native(BackendId),
    Journal(BackendId),
    Worker,
    Keep,
}

type Key = (Option<String>, String);

fn skip_cleanup(error: &Fail, session: &str, remote: bool) -> bool {
    let Fail::Other { message, code } = error else {
        return false;
    };
    // A paired host may preserve its IPC code only as the leading [code] marker.
    let code = code
        .as_deref()
        .filter(|code| *code != "port_error")
        .or_else(|| {
            message
                .strip_prefix('[')?
                .split_once("] ")
                .map(|(code, _)| code)
        });
    if let Some(code) = code {
        if code == "bot_session_file" {
            eprintln!("[bots] leaving orphaned session {session}: {message}");
            return true;
        }
        return matches!(
            code,
            "no_such_session" | "session_not_found" | "session_deleted"
        ) || (remote
            && matches!(
                code,
                "remote_offline" | "remote_unknown_device" | "remote_timeout"
            ));
    }
    // Older hosts report a stale tab id as text. Never match a nested failure or another session.
    let Some(suffix) = message.strip_prefix(&format!("Cannot identify session {session}")) else {
        return matches!(message.as_str(), "Not found" | "no_such_session");
    };
    matches!(suffix, "" | "." | ": Not found")
        || (remote
            && suffix.starts_with(" on ")
            && match suffix.split_once(": ") {
                Some((_, reason)) => reason == "Not found",
                None => suffix.ends_with('.'),
            })
}

fn saved_file_exists(path: &str) -> bool {
    // Only a stored reference, with no live holder or index row. Never infer
    // permission to delete a file whose presence could not be established.
    Path::new(path).try_exists().unwrap_or_else(|error| {
        eprintln!("[bots] could not inspect saved session, leaving it in place: {error} ({path})");
        false
    })
}

#[derive(Default)]
pub(super) struct DeletePlan(BTreeMap<Key, Action>);

impl DeletePlan {
    pub(super) fn preview(&self, bot_id: &str) -> Value {
        fn field(hash: &mut Sha256, text: &str) {
            hash.update((text.len() as u64).to_be_bytes());
            hash.update(text.as_bytes());
        }
        let mut hash = Sha256::new();
        field(&mut hash, bot_id);
        let mut counts = [0usize; 3];
        for ((device, session), action) in &self.0 {
            let class = match action {
                Action::Chat
                | Action::Prior(_)
                | Action::Native(_)
                | Action::Hosted
                | Action::Journal(_) => 0,
                Action::Worker => 1,
                Action::Keep => 2,
            };
            counts[class] += 1;
            hash.update([class as u8, u8::from(device.is_some())]);
            if let Some(device) = device {
                field(&mut hash, device);
            }
            field(&mut hash, session);
            match action {
                Action::Native(backend) => field(&mut hash, &backend.to_string()),
                Action::Journal(backend) => {
                    field(&mut hash, "closed native journal");
                    field(&mut hash, &backend.to_string());
                }
                Action::Hosted => field(&mut hash, "hosted tab"),
                Action::Prior(backend) => {
                    field(&mut hash, "closed predecessor");
                    if let Some(backend) = backend {
                        field(&mut hash, &backend.to_string());
                    }
                }
                _ => {}
            }
        }
        let [chats, workers, kept] = counts;
        json!({ "chats": chats, "workers": workers, "kept": kept, "digest": crate::hex(&hash.finalize()) })
    }

    pub(super) fn chats(&self) -> impl Iterator<Item = &String> {
        self.0.iter().filter_map(|((_, path), action)| {
            matches!(action, Action::Chat | Action::Prior(None)).then_some(path)
        })
    }

    /// Runs the plan and returns what it removed, for the owner's views to drop exactly that: each chat, worker and
    /// native or hosted session (`path`, a tab-only chat's tab id) and the paired computer it was on (`device`). Only a
    /// cleanup that succeeded is in it: a kept worker's session stays, and one skipped (gone already, or on a computer
    /// that is offline) was not removed here.
    pub(super) async fn apply(&self, control: &AgentControl, id: &str) -> R<Value> {
        let mut deleted = Vec::new();
        let mut pending = self
            .0
            .iter()
            .filter(|(_, a)| matches!(a, Action::Prior(_)))
            .chain(
                self.0
                    .iter()
                    .filter(|(_, a)| !matches!(a, Action::Prior(_))),
            );
        while let Some(((device, session), action)) = pending.next() {
            let cleaned = match action {
                Action::Prior(backend) => {
                    control
                        .host
                        .ask::<()>(
                            "bots.cleanupSession",
                            json!({"session":session,"onlyIfClosed":true,"backend":backend}),
                        )
                        .await
                }
                Action::Hosted => {
                    control
                        .host
                        .ask::<()>("bots.closeHosted", json!({"session":session}))
                        .await
                }
                Action::Native(backend) => {
                    let closed = control
                        .host
                        .ask::<()>(
                            "bots.closeNative",
                            json!({"session":session,"backend":backend}),
                        )
                        .await;
                    match closed {
                        Err(error) if !skip_cleanup(&error, session, false) => Err(error),
                        // The tombstone only once the journal is gone: a refused delete leaves none.
                        _ => self
                            .delete_journal(
                                AdapterRegistry::journal_id(*backend, session).as_deref(),
                                *backend,
                            )
                            .map(|()| {
                                crate::sessions::deleted::add_of(session, None, Some(*backend));
                            }),
                    }
                }
                Action::Journal(backend) => self.delete_journal(Some(session), *backend),
                _ => {
                    control
                        .host
                        .cleanup_bot_session(session, device.as_deref(), *action == Action::Keep)
                        .await
                }
            };
            if let Err(error) = &cleaned
                && (matches!(action, Action::Prior(_))
                    || !skip_cleanup(error, session, device.is_some()))
            {
                let left = pending
                    .map(|((host, path), _)| {
                        format!("{path} ({})", host.as_deref().unwrap_or("local"))
                    })
                    .collect::<Vec<_>>();
                let unattempted = if left.is_empty() {
                    String::new()
                } else {
                    format!(" Not processed: {}.", left.join(", "))
                };
                return fail(format!(
                    "Could not clean up a bot session on {}: {} ({session}). The bot was kept. Retry its deletion to finish.{unattempted}",
                    device.as_deref().unwrap_or("this computer"),
                    error.message()
                ));
            }
            if cleaned.is_ok() && *action != Action::Keep {
                deleted.push(match device {
                    Some(device) => json!({ "path": session, "device": device }),
                    None => json!({ "path": session }),
                });
            }
            if matches!(action, Action::Worker | Action::Keep) {
                control.bots().change(id, |bot| {
                    bot.workers
                        .retain(|worker| worker.session != *session || worker.device != *device)
                });
                control.bots_changed();
            }
        }
        Ok(Value::Array(deleted))
    }

    fn delete_journal(&self, id: Option<&str>, backend: BackendId) -> R<()> {
        if let (Some(store), Some(id)) = (
            crate::agent::ipc::shared_service()
                .registry()
                .journal_store(),
            id,
        ) {
            crate::sessions::delete_journal_id_with_aliases(store, id, backend)
                .map_err(|e| Fail::Tool(e.to_string()))?;
        }
        Ok(())
    }

    pub(super) fn covers(&self, remaining: &Self) -> bool {
        remaining
            .0
            .iter()
            .all(|(key, action)| self.0.get(key) == Some(action))
    }
}

impl AgentControl {
    pub(super) async fn bot_delete_plan(&self, bot: &BotRecord) -> R<DeletePlan> {
        if bot.moving.is_some() {
            return fail("The bot's folder is moving. Try again after the move.");
        }
        let stored = self.host.stored(None, None).await?;
        let state = self.host.state();
        let mut plan = DeletePlan::default();
        let folder = path_key(&bot.folder);
        // `~/.momo/bots`, or the `~/.omp/bots` an older Momo made bots in.
        let managed = self
            .bots_root
            .as_deref()
            .and_then(Path::to_str)
            .is_some_and(|root| {
                managed_bot_root_keys(root)
                    .iter()
                    .any(|root| below_bots_root(&folder, root))
            });
        // A bot in a managed bots folder reached through a link owns no session by its folder alone: the link may lead
        // into a project whose sessions are the owner's own.
        let through_link = self.bots_root.as_deref().is_some_and(|root| {
            crate::paths::bot_folder_through_link(root, Path::new(&bot.folder))
        });
        let here = |cwd: &str| !through_link && !cwd.is_empty() && path_key(cwd) == folder;
        let chat = |cwd: &str, stamp: Option<&str>, path: &str| {
            here(cwd)
                || bot.has_session(path)
                || bot.chat_pins.iter().any(|pin| pin.path == path)
                || (managed
                    && stamp == Some(&bot.id)
                    && !cwd.is_empty()
                    && Path::new(&path_key(cwd)).starts_with(&folder))
        };
        let mut local: HashMap<&str, &str> = HashMap::new();
        let mut protected = std::collections::HashSet::new();
        for row in stored.iter().filter(|row| row.device.is_none()) {
            local.insert(&row.path, &row.cwd);
            if row.bot_chat_id.as_deref().is_some_and(|id| id != bot.id) {
                protected.insert(row.path.as_str());
            } else if chat(&row.cwd, row.bot_chat_id.as_deref(), &row.path) {
                plan.0.insert((None, row.path.clone()), Action::Chat);
            }
        }
        let hosted = self
            .host
            .ask::<Option<Vec<(String, String, Option<String>)>>>("bots.hostedTabs", json!({}))
            .await?
            .unwrap_or_default();
        for (tab, cwd, path) in &hosted {
            if here(cwd) {
                if let Some(path) = path {
                    local.insert(path, cwd);
                    if !protected.contains(path.as_str()) {
                        plan.0.insert((None, path.clone()), Action::Chat);
                    }
                } else {
                    plan.0.insert((None, tab.clone()), Action::Hosted);
                }
            }
        }
        for tab in state.tabs.iter().filter(|tab| tab.device.is_none()) {
            let path = tab
                .session_path
                .as_deref()
                .filter(|p| !p.is_empty())
                .unwrap_or(&tab.tab_id);
            local.insert(path, &tab.cwd);
            let key = (None, path.to_owned());
            if tab.bot_chat_id.as_deref().is_some_and(|id| id != bot.id) || protected.contains(path)
            {
                protected.insert(path);
                plan.0.remove(&key);
                continue;
            }
            if chat(&tab.cwd, tab.bot_chat_id.as_deref(), path) {
                let native = tab.backend.filter(|backend| {
                    *backend != BackendId::Omp
                        && tab.session_path.is_some()
                        && !Path::new(path).is_absolute()
                });
                plan.0
                    .insert(key, native.map_or(Action::Chat, Action::Native));
            } else {
                plan.0.remove(&key);
            }
        }
        for path in bot
            .home
            .iter()
            .chain(&bot.sessions)
            .chain(bot.chat_pins.iter().map(|pin| &pin.path))
        {
            // A header-only chat need not have a picker row or an open tab.
            if !protected.contains(path.as_str())
                && (local.contains_key(path.as_str()) || saved_file_exists(path))
                && !self.bots().all().iter().any(|other| {
                    other.id != bot.id
                        && (other.has_session(path)
                            || local
                                .get(path.as_str())
                                .is_some_and(|cwd| path_key(cwd) == path_key(&other.folder)))
                })
            {
                plan.0.entry((None, path.clone())).or_insert(Action::Chat);
            }
        }
        // A closed provider session is no longer in the tab pool or stock omp index.
        if let Some(store) = crate::agent::ipc::shared_service()
            .registry()
            .journal_store()
        {
            let live = state
                .tabs
                .iter()
                .filter(|tab| tab.device.is_none())
                .filter_map(|tab| {
                    AdapterRegistry::journal_id(tab.backend?, tab.session_path.as_deref()?)
                })
                .collect::<std::collections::HashSet<_>>();
            let other_chats = self
                .bots()
                .all()
                .iter()
                .filter(|other| other.id != bot.id)
                .flat_map(|other| {
                    other
                        .home
                        .iter()
                        .chain(&other.sessions)
                        .chain(other.chat_pins.iter().map(|pin| &pin.path))
                        .chain(other.superseded_sessions.keys())
                })
                .cloned()
                .collect::<Vec<_>>();
            for id in store.list_ids().map_err(|e| Fail::Tool(e.to_string()))? {
                if !live.contains(&id)
                    && let Some(header) =
                        store.header(&id).map_err(|e| Fail::Tool(e.to_string()))?
                    && header
                        .cwd
                        .as_deref()
                        .and_then(Path::to_str)
                        .is_some_and(here)
                    && !protected
                        .iter()
                        .copied()
                        .chain(other_chats.iter().map(String::as_str))
                        .any(|session| {
                            session == id
                                || AdapterRegistry::journal_id(header.backend, session).as_deref()
                                    == Some(&id)
                        })
                {
                    plan.0
                        .entry((None, id))
                        .or_insert(Action::Journal(header.backend));
                }
            }
        }
        for worker in &bot.workers {
            let key = (worker.device.clone(), worker.session.clone());
            if plan.0.contains_key(&key) {
                continue;
            }
            let other_chat = match worker.device.as_deref() {
                None => {
                    let cwd = match local.get(worker.session.as_str()) {
                        Some(cwd) => *cwd,
                        None if state
                            .tabs
                            .iter()
                            .any(|tab| tab.device.is_none() && tab.tab_id == worker.session) =>
                        {
                            return fail(format!(
                                "Worker {} now has a session file. Reopen the delete confirmation after its link updates.",
                                worker.session
                            ));
                        }
                        None if saved_file_exists(&worker.session) => &worker.cwd,
                        None => continue,
                    };
                    self.bots().all().iter().any(|other| {
                        other.id != bot.id
                            && (path_key(&other.folder) == path_key(cwd)
                                || other.has_session(&worker.session))
                    })
                }
                Some(device) => self
                    .across()
                    .copies
                    .has_chat(device, &worker.session, &worker.cwd),
            };
            let owned = !(other_chat
                || (worker.device.is_none() && protected.contains(worker.session.as_str())))
                && self.worker_opened_by_bot(bot, worker);
            plan.0
                .insert(key, if owned { Action::Worker } else { Action::Keep });
        }
        // Superseded chats are absent from the picker, including unpinned
        // files in a custom folder. Never rely on a historical path alone.
        let bots = self.bots();
        for path in bot.superseded_sessions.keys() {
            let key = (None, path.clone());
            // Replace the generic folder-based journal cleanup too. A
            // predecessor has to be closed and independently verified.
            if !Path::new(path).is_absolute() {
                plan.0.retain(|(_, id), action| {
                    !matches!(action, Action::Journal(backend)
                        if AdapterRegistry::journal_id(*backend, path).as_ref() == Some(id))
                });
            }
            plan.0.remove(&key);
            if protected.contains(path.as_str())
                || !crate::sessions::bot_history::exclusive(bots.all(), bot, path)
            {
                continue;
            }
            if state
                .tabs
                .iter()
                .any(|tab| tab.device.is_none() && tab.session_path.as_ref() == Some(path))
                || hosted
                    .iter()
                    .any(|(_, _, file)| file.as_ref() == Some(path))
            {
                return fail("Close the earlier conversation before deleting this bot.");
            }
            let backend = if Path::new(path).is_absolute() {
                if !crate::agentctl::runtime::owned_stock_chat(bot, path) {
                    continue;
                }
                None
            } else {
                let Some(profile) = bots.profile() else {
                    continue;
                };
                let Some(handle) =
                    crate::sessions::bot_history::prior_native_for_delete(profile, bot, path)
                        .map_err(|e| Fail::Tool(e.message))?
                else {
                    continue;
                };
                Some(handle.backend)
            };
            plan.0.insert(key, Action::Prior(backend));
        }
        Ok(plan)
    }
}
