//! Retiring a finished item's workers that the tab path no longer reaches (#602): a worker whose opener's tab is gone
//! (closed this launch, or a relaunch's whose bot chat is not back, so that no opener is named at all), and the saved
//! session of a worker whose tab closed before its item was done or canceled (a problem verdict, an orphan close, a
//! failed delete, the person's close, a relaunch). Both used to stay for good, one sidebar row each.
//!
//! The safety rules are the tab path's (`auto.rs`): the person's typing (the whole saved transcript), a view, a draft,
//! and a Momo worktree that is not landed and clean each keep the session. A folder Momo did not make (a plain one, a
//! main checkout, the person's own linked worktree) is never touched: the saved session goes alone.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::super::AgentControl;
use super::super::host::canonical_local_path_key;
use super::super::text::{transcript_ending, waits};
use super::super::types::{ControlTab, StoredSession, TabStatus};
use super::auto::same_worker_session;
use crate::agent::types::{BackendId, DirectApiProvider, ProviderCliKind};
use crate::agentctl::journal::bots::WorkerOrigin;
use crate::agentctl::journal::session_fates::{FateState, FatedSession};

/// How long a session kept for a reason that can change (an unlanded worktree, a transcript that could not be read,
/// a row the list did not show yet) waits before it is judged again.
const STORED_RECHECK_MS: f64 = 10.0 * 60_000.0;

/// Who a stored retirement names in the session's fate.
const RETIRED_BY: &str = "Momo (the bot closed its worker’s item)";

/// Every backend whose conversations the catalog lists under a `momo-journal:` ref.
const JOURNAL_BACKENDS: [BackendId; 9] = [
    BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
    BackendId::ProviderCli(ProviderCliKind::Codex),
    BackendId::ProviderCli(ProviderCliKind::Antigravity),
    BackendId::ProviderCli(ProviderCliKind::GenericPty),
    BackendId::DirectApi(DirectApiProvider::Anthropic),
    BackendId::DirectApi(DirectApiProvider::OpenAi),
    BackendId::DirectApi(DirectApiProvider::Google),
    BackendId::DirectApi(DirectApiProvider::OpenRouter),
    BackendId::DirectApi(DirectApiProvider::OpenAiCompatible),
];

/// A local session file's key that a Windows spelling (case, separators, a verbatim prefix) does not change.
fn file_key(path: &str) -> Option<String> {
    path.ends_with(".jsonl")
        .then(|| canonical_local_path_key(path))
}

/// Whether the catalog's `listed` ref is the saved session an item bound as `session`: the same id or file, or the
/// journal ref the catalog lists a Provider CLI or Direct API conversation `session` under.
fn lists(listed: &str, session: &str, session_file: Option<&str>) -> bool {
    if listed == session {
        return true;
    }
    if let Some(key) = session_file {
        return file_key(listed).as_deref() == Some(key);
    }
    let Some((name, _)) = listed
        .strip_prefix("momo-journal:")
        .and_then(|rest| rest.split_once(':'))
    else {
        return false;
    };
    JOURNAL_BACKENDS
        .iter()
        .filter(|backend| backend.canonical_name() == name)
        .filter_map(|backend| {
            crate::agent::registry::AdapterRegistry::journal_id(*backend, session)
                .map(|id| crate::sessions::journal_ref(*backend, &id))
        })
        .any(|reference| reference == listed)
}

/// Whether a live tab holds the saved session `session` on `device`.
fn held(
    tabs: &[ControlTab],
    device: Option<&str>,
    session: &str,
    session_file: Option<&str>,
) -> bool {
    tabs.iter().any(|tab| {
        tab.device.as_deref() == device
            && (same_worker_session(tab, session)
                || session_file.is_some_and(|key| {
                    tab.session_path.as_deref().and_then(file_key).as_deref() == Some(key)
                }))
    })
}

/// The root of the checkout the nearest `.git` at or above `cwd` makes, when that `.git` is a file (a linked
/// worktree's, or a submodule's); None for a plain folder and a main checkout, neither of them a folder to remove.
/// A subfolder of a worktree git cannot read now (a detached HEAD, a rebase stopped midway) still names its root.
fn linked_root(cwd: &Path) -> Option<PathBuf> {
    cwd.ancestors()
        .find_map(|folder| {
            let git = folder.join(".git");
            if git.is_file() {
                Some(Some(folder.to_path_buf()))
            } else {
                git.exists().then_some(None)
            }
        })
        .flatten()
}

/// What a stored pass decided for one session.
enum Judged {
    /// Deleted, gone, or never to be touched: not judged again this launch.
    Settled,
    /// Kept for a reason that can change.
    Later,
    /// A tab holds it now (the tab path judges it), or its owner reopened its item meanwhile: not this pass's.
    Held,
}

impl AgentControl {
    /// The workers a gone opener left (its tab closed, or not back since a relaunch) whose items are over: nobody else
    /// would ever close them. Resting ones close as an orphan's children do, and their saved sessions retire with the
    /// stored pass. `only`: just that worker.
    pub(super) async fn retire_orphaned(&self, opener: &str, only: Option<&str>) {
        let candidates: Vec<ControlTab> = {
            let state = self.host.state();
            if state.outside_caller(opener).is_some() {
                return;
            }
            state
                .tabs
                .iter()
                .filter(|tab| {
                    state.parent_of(&tab.tab_id) == Some(opener)
                        && only.is_none_or(|id| id == tab.tab_id)
                        && tab.auto_closable
                })
                .cloned()
                .collect()
        };
        let children = self.retirable(candidates, |now| now.auto_closable).await;
        if children.is_empty() {
            return;
        }
        self.close_orphans(children, None).await;
        self.retire_stored_workers().await;
    }

    /// What the sweep retires itself (#602), at most one pass at a time: the workers no opener names, then the saved
    /// sessions no tab holds.
    pub async fn retire_leftovers(&self) {
        if std::mem::replace(&mut self.mem().retiring_unparented, true) {
            return;
        }
        self.retire_unparented().await;
        self.mem().retiring_unparented = false;
        self.retire_stored_workers().await;
    }

    /// The workers a relaunch brought back without their opener: the pool keeps that an agent's open made the tab
    /// (`agent_worker`) but names no opener until the bot's chat is back, so no opener's pass reaches them, and a bot
    /// whose chat stays closed left them for good. Those whose items are over close here, judged as `retire_orphaned`
    /// judges a restored one, and their saved sessions retire with the stored pass after.
    async fn retire_unparented(&self) {
        let candidates: Vec<ControlTab> = {
            let state = self.host.state();
            if !state.enabled {
                return;
            }
            state
                .tabs
                .iter()
                .filter(|tab| {
                    tab.agent_worker && !tab.auto_closable && state.parent_of(&tab.tab_id).is_none()
                })
                .cloned()
                .collect()
        };
        let children = self
            .retirable(candidates, |now| now.agent_worker && !now.auto_closable)
            .await;
        if !children.is_empty() {
            self.close_orphans(children, None).await;
        }
    }

    /// Which of the worker tabs `candidates` a retirement may close: resting as the tab path's auto-close requires
    /// (`auto_close_pass`), their items over, and, for one a relaunch brought back, nobody's typing in the saved
    /// transcript. `standing` reads whether a tab still stands as it did (`moved_from`) once that read is back.
    async fn retirable(
        &self,
        candidates: Vec<ControlTab>,
        standing: impl Fn(&ControlTab) -> bool + Copy,
    ) -> Vec<String> {
        let now = self.now();
        let mut children = Vec::new();
        for tab in candidates {
            // `close_orphans` asks part of this again as it closes; the rest is the tab path's own.
            if tab.busy
                || tab.setup_pending
                || tab.resuming
                || waits(&tab)
                || tab.recovering()
                || tab.cut_off.is_some()
                || tab.looked
                || tab.user_touched
                || tab.hidden
                || tab.viewing
                || tab.session_moved
                || !matches!(
                    tab.status,
                    TabStatus::Ready | TabStatus::Asleep | TabStatus::Error | TabStatus::Exited
                )
                || !self.children_of(&tab.tab_id).is_empty()
                || self.owed(&tab)
            {
                continue;
            }
            if self.unlinked_bot_worker(&tab) {
                if self.transcript_spares(&tab, now).await {
                    self.retire_unlinked_orphan(&tab).await;
                }
                continue;
            }
            if self.worker_item_finished(&tab) != Some(true)
                || !self.transcript_spares(&tab, now).await
            {
                continue;
            }
            // Main's state may have moved while the transcript was read: a later pass judges what it shows then.
            if self.moved_from(&tab, standing) {
                continue;
            }
            children.push(tab.tab_id);
        }
        children
    }

    /// Only an explicit spawn record can authorize orphan cleanup. A bot
    /// may also be handed a person's session or observe a parent link.
    pub(super) fn unlinked_bot_worker(&self, tab: &ControlTab) -> bool {
        tab.agent_worker
            && tab.device.is_none()
            && self.worker_item_finished(tab).is_none()
            && !super::worker_opener::has_live_opener(&self.host.state(), &tab.tab_id)
            && self.bots().all().iter().any(|bot| {
                bot.workers.iter().any(|worker| {
                    worker.origin == Some(WorkerOrigin::Opened)
                        && worker.device.is_none()
                        && same_worker_session(tab, &worker.session)
                })
            })
    }

    /// Whether a message sent to the tab is still owed to it (not yet in its journal): work it has not done.
    pub(super) fn owed(&self, tab: &ControlTab) -> bool {
        matches!(
            (&self.send_outbox, &tab.session_path),
            (Some(outbox), Some(path)) if !outbox.owed_to(path, tab.device.as_deref()).is_empty()
        )
    }

    /// Whether the saved transcript of a tab a relaunch brought back lets it close: the launch's typing mark did not
    /// survive the relaunch, the transcript did. One that cannot be read waits; the person's prompt in it keeps it.
    async fn transcript_spares(&self, tab: &ControlTab, now: f64) -> bool {
        let Some(path) = tab.session_path.clone() else {
            return false;
        };
        let key = (tab.device.clone(), path);
        if self
            .mem()
            .stored_judged
            .get(&key)
            .is_some_and(|at| *at > now)
        {
            return false;
        }
        let saved = self.saved_ending(tab).await;
        let kept = if saved.empty {
            now + STORED_RECHECK_MS
        } else if saved.ending.person_prompted {
            f64::INFINITY
        } else if !saved.ending.delivered {
            now + STORED_RECHECK_MS
        } else {
            return true;
        };
        self.mem().stored_judged.insert(key, kept);
        false
    }

    /// The saved sessions of finished items' workers that no tab holds go, as the tab path deletes a retired
    /// worker's: once at launch's first sweep (what earlier launches left), on every sweep after, and after
    /// `momo_item done`/`cancel`. One pass at a time; a call during a pass runs it again after.
    pub async fn retire_stored_workers(&self) {
        {
            let mut mem = self.mem();
            if mem.retiring_stored.0 {
                mem.retiring_stored.1 = true;
                return;
            }
            mem.retiring_stored = (true, false);
        }
        loop {
            self.retire_stored_pass().await;
            let mut mem = self.mem();
            if !mem.retiring_stored.1 {
                mem.retiring_stored = (false, false);
                return;
            }
            mem.retiring_stored.1 = false;
        }
    }

    async fn retire_stored_pass(&self) {
        let now = self.now();
        let candidates: Vec<(Option<String>, String)> = {
            let state = self.host.state();
            if !state.enabled {
                return;
            }
            let finished = self.items().finished_worker_sessions();
            let mem = self.mem();
            finished
                .into_iter()
                .filter(|key| mem.stored_judged.get(key).is_none_or(|at| *at <= now))
                .filter(|(device, session)| {
                    !held(
                        &state.tabs,
                        device.as_deref(),
                        session,
                        file_key(session).as_deref(),
                    )
                })
                .collect()
        };
        if candidates.is_empty() {
            return;
        }
        let mut judged: HashMap<(Option<String>, String), f64> = HashMap::new();
        // Only this computer's: whether a paired host's folder is a worktree git keeps cannot be read from here, and a
        // session that names its only checkout must stay.
        let (local, remote): (Vec<_>, Vec<_>) = candidates
            .into_iter()
            .partition(|(device, _)| device.is_none());
        for key in remote {
            judged.insert(key, f64::INFINITY);
        }
        if !local.is_empty() {
            match self.host.stored(None, None).await {
                Ok(rows) => {
                    for (device, session) in local {
                        let verdict = self.retire_stored(&rows, &session).await;
                        let at = match verdict {
                            Judged::Settled => f64::INFINITY,
                            Judged::Later => now + STORED_RECHECK_MS,
                            Judged::Held => continue,
                        };
                        judged.insert((device, session), at);
                    }
                }
                Err(error) => {
                    eprintln!(
                        "[auto-close] could not list saved sessions: {}",
                        error.message()
                    );
                }
            }
        }
        self.mem().stored_judged.extend(judged);
    }

    /// One finished worker's saved session on this computer.
    async fn retire_stored(&self, rows: &[StoredSession], session: &str) -> Judged {
        let session_file = file_key(session);
        let isolated;
        let (row, history) = match rows
            .iter()
            .find(|row| lists(&row.path, session, session_file.as_deref()))
        {
            Some(row) => (row, None),
            None => {
                let Some((row, messages)) = crate::sessions::ipc::isolated_worker(session).await
                else {
                    return Judged::Later;
                };
                isolated = row;
                (&isolated, Some(messages))
            }
        };
        if self.host.state().deleted_at_path(&row.path, None).is_some()
            || self
                .fates()
                .of(&row.path, None)
                .is_some_and(|fate| fate.state == FateState::Deleted)
        {
            return Judged::Settled;
        }
        if row.hidden || row.bot_chat_id.is_some() {
            return Judged::Settled;
        }
        if row.tab_id.is_some() || row.elsewhere.is_some() {
            return Judged::Held;
        }
        // The person's own prompt anywhere in it keeps it, as it keeps a tab (`noteUserPrompt`). A transcript that
        // cannot be read proves nothing.
        let messages = match history {
            Some(messages) => messages,
            None => self.host.stored_messages(row).await.unwrap_or_default(),
        };
        if messages.is_empty() {
            return Judged::Later;
        }
        let ending = transcript_ending(&messages);
        if ending.person_prompted {
            return Judged::Settled;
        }
        if !ending.delivered
            || self.send_outbox.as_ref().is_some_and(|outbox| {
                !outbox.owed_to(session, None).is_empty()
                    || !outbox.owed_to(&row.path, None).is_empty()
            })
        {
            return Judged::Later;
        }
        // Its owner may have reopened the item while the transcript was read, and again while git was asked.
        let finished = || self.items().worker_session_finished(None, session);
        if !finished() {
            return Judged::Held;
        }
        if !self.retire_stored_checkout(row, finished).await {
            return Judged::Later;
        }
        if !finished() {
            return Judged::Held;
        }
        if held(
            &self.host.state().tabs,
            None,
            session,
            session_file.as_deref(),
        ) {
            return Judged::Held;
        }
        let row = StoredSession {
            native_handle: None,
            ..row.clone()
        };
        if let Err(error) = self.host.delete_stored(&row, true).await {
            if error.has_code("session_open_in_tab") || error.has_code("session_running") {
                return Judged::Held;
            }
            eprintln!(
                "[auto-close] could not delete retired session {}: {}",
                row.path,
                error.message()
            );
            return Judged::Later;
        }
        {
            let mut mem = self.mem();
            mem.stored.delete(&row.id);
        }
        self.fates().deleted(
            FatedSession {
                native_handle: None,
                ids: vec![row.id.clone()],
                path: Some(row.path.clone()),
                device: None,
                title: row.title.clone(),
                hidden: false,
                cwd: row.cwd.clone(),
                opened_by_session: None,
                opened_by_device: None,
            },
            RETIRED_BY,
            None,
        );
        Judged::Settled
    }

    /// Whether the session's folder lets it go. Only a worktree Momo made (`momo_made_below`) goes with it, and only
    /// as git removes a landed and clean one (the tab path's `removeSafeWorktree`, never `--force`); while another
    /// open tab works in it, or git cannot read it now, it stays and so does the session. Any other folder (none, a
    /// plain one, a main checkout, the person's own linked worktree) is never touched: the session goes alone.
    /// `finished`: whether the item is still over, asked again just before git removes anything.
    async fn retire_stored_checkout(
        &self,
        row: &StoredSession,
        finished: impl Fn() -> bool,
    ) -> bool {
        if row.cwd.is_empty() {
            return true;
        }
        let Some(root) = linked_root(Path::new(&row.cwd)) else {
            return true;
        };
        if !crate::git::momo_made_below(&self.momo_home, &root).await {
            return true;
        }
        // Momo's worktree that git cannot place now (a detached HEAD, a rebase stopped midway, no git) is no proof
        // that nothing in it is unlanded.
        let Some(worktree) = self.host.linked_checkout(&row.cwd, None).await else {
            return false;
        };
        let tree = canonical_local_path_key(&worktree.path);
        if tree != canonical_local_path_key(&root.to_string_lossy())
            || !crate::git::momo_made_below(&self.momo_home, Path::new(&worktree.path)).await
        {
            return false;
        }
        let inside = |path: &str| {
            let path = canonical_local_path_key(path);
            path == tree
                || path
                    .strip_prefix(tree.as_str())
                    .is_some_and(|rest| rest.starts_with(['/', '\\']))
        };
        let in_use = self.host.state().tabs.iter().any(|tab| {
            tab.device.is_none()
                && (tab.worktree.as_ref().is_some_and(|own| inside(&own.path))
                    || (!tab.cwd.is_empty() && inside(&tab.cwd)))
        });
        if in_use || !finished() {
            return false;
        }
        match self
            .host
            .remove_safe_worktree(&worktree, None, Some(&row.path))
            .await
        {
            Ok(removed) => removed.is_some(),
            Err(error) => {
                eprintln!("[auto-close] kept {}: {}", worktree.path, error.message());
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::auto::tests::{append, boss, saved_file, saved_reads, saved_rig};
    use crate::agentctl::service::types::ControlTab;

    /// A worker a relaunch restored is judged by its saved transcript on each sweep that reaches it: its file is read
    /// again only once it changed (#786), and one on another computer is asked every time.
    #[tokio::test]
    async fn a_restored_worker_s_saved_file_is_read_again_only_once_it_changed() {
        let file = saved_file("retire");
        let worker = json!({ "tabId": "kid", "title": "kid", "cwd": "/w", "status": "asleep", "busy": false,
                             "asks": [], "hidden": false, "sessionPath": file.to_string_lossy(),
                             "restored": true, "agentWorker": true });
        let run = json!([
            { "role": "user", "attribution": "agent",
              "content": "<momo-agent-message from=\"Ada chat\">\nMake it\n</momo-agent-message>" },
            { "role":"assistant","content":[{"type":"toolCall","id":"finish","name":"momo_report","arguments":{"kind":"done"}}] },
            { "role":"toolResult","toolCallId":"finish","content":"Delivered." },
            { "role": "assistant", "content": "Made.\nResult: ok", "stopReason": "stop" }
        ]);
        let (control, asked) = saved_rig(vec![boss(), worker.clone()], run);
        let tab: ControlTab = serde_json::from_value(worker.clone()).unwrap();
        assert!(control.transcript_spares(&tab, 1.0).await);
        assert!(control.transcript_spares(&tab, 1.0).await);
        assert_eq!(saved_reads(&asked), 1, "the same file is not read again");
        append(&file);
        assert!(control.transcript_spares(&tab, 1.0).await);
        assert_eq!(saved_reads(&asked), 2, "a written file is read again");

        let mut remote = worker;
        remote["device"] = json!("dev-1");
        let remote: ControlTab = serde_json::from_value(remote).unwrap();
        control.transcript_spares(&remote, 1.0).await;
        control.transcript_spares(&remote, 1.0).await;
        assert_eq!(
            saved_reads(&asked),
            4,
            "another computer's file is asked for each time"
        );
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }
}
