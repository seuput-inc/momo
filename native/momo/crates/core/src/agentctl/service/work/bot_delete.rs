//! The owner previews and executes the same classification on the computer that owns the bot.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::super::AgentControl;
use super::super::fail::{Fail, R, fail};
use crate::agentctl::journal::bots::BotRecord;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Chat,
    Worker,
    Keep,
}

type Key = (Option<String>, String);

fn skip_cleanup(error: &Fail, session: &str, remote: bool) -> bool {
    let Fail::Other { message, code } = error else {
        return false;
    };
    // A paired host may preserve its IPC code only as the leading [code] marker.
    let code = code.as_deref().or_else(|| {
        message
            .strip_prefix('[')?
            .split_once("] ")
            .map(|(code, _)| code)
    });
    if let Some(code) = code {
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

fn saved_file_exists(path: &str) -> R<bool> {
    Path::new(path)
        .try_exists()
        .map_err(|error| Fail::Tool(format!("{path}: {error}")))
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
                Action::Chat => 0,
                Action::Worker => 1,
                Action::Keep => 2,
            };
            counts[class] += 1;
            hash.update([class as u8, u8::from(device.is_some())]);
            if let Some(device) = device {
                field(&mut hash, device);
            }
            field(&mut hash, session);
        }
        let [chats, workers, kept] = counts;
        json!({ "chats": chats, "workers": workers, "kept": kept, "digest": crate::hex(&hash.finalize()) })
    }

    pub(super) fn chats(&self) -> impl Iterator<Item = &String> {
        self.0
            .iter()
            .filter_map(|((_, path), action)| (*action == Action::Chat).then_some(path))
    }

    pub(super) async fn apply(&self, control: &AgentControl, id: &str) -> R<()> {
        let mut pending = self.0.iter();
        while let Some(((device, session), action)) = pending.next() {
            if let Err(error) = control
                .host
                .cleanup_bot_session(session, device.as_deref(), *action == Action::Keep)
                .await
                && !skip_cleanup(&error, session, device.is_some())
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
                    "{session} on {}: {}.{unattempted} The bot was kept. Retry its deletion to finish.",
                    device.as_deref().unwrap_or("this computer"),
                    error.message()
                ));
            }
            if *action != Action::Chat {
                control.bots().change(id, |bot| {
                    bot.workers
                        .retain(|worker| worker.session != *session || worker.device != *device)
                });
                control.bots_changed();
            }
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
        let mut local: HashMap<&str, &str> = stored
            .iter()
            .filter(|row| row.device.is_none())
            .map(|row| (row.path.as_str(), row.cwd.as_str()))
            .collect();
        for tab in state.tabs.iter().filter(|tab| tab.device.is_none()) {
            let path = tab
                .session_path
                .as_deref()
                .filter(|p| !p.is_empty())
                .unwrap_or(&tab.tab_id);
            local.insert(path, &tab.cwd);
        }
        for (&path, &cwd) in &local {
            if cwd == bot.folder {
                plan.0.insert((None, path.to_owned()), Action::Chat);
            }
        }
        for path in bot.home.iter().chain(&bot.sessions) {
            // A header-only chat need not have a picker row or an open tab.
            if !local.contains_key(path.as_str()) && saved_file_exists(path)? {
                plan.0.insert((None, path.clone()), Action::Chat);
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
                        None if saved_file_exists(&worker.session)? => &worker.cwd,
                        None => continue,
                    };
                    self.bots().all().iter().any(|other| {
                        other.id != bot.id
                            && (other.folder == cwd || other.has_session(&worker.session))
                    })
                }
                Some(device) => self
                    .across()
                    .copies
                    .has_chat(device, &worker.session, &worker.cwd),
            };
            let owned = !other_chat && self.worker_opened_by_bot(bot, worker);
            plan.0
                .insert(key, if owned { Action::Worker } else { Action::Keep });
        }
        Ok(plan)
    }
}
