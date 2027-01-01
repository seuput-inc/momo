//! Retiring a finished item's workers that the tab path no longer reaches (#602): a worker whose opener's tab is gone
//! (closed this launch, or a relaunch's whose bot chat is not back, so that no opener is named at all), and the saved
//! session of a worker whose tab closed before its item was done or canceled (a problem verdict, an orphan close, a
//! failed delete, the person's close, a relaunch). Both used to stay for good, one sidebar row each.
//!
//! The safety rules are the tab path's (`auto.rs`): the person's typing (the whole saved transcript), a view, a draft,
//! and a Momo worktree that is not landed and clean each keep the session. A folder Momo did not make (a plain one, a
//! main checkout, the person's own linked worktree) is never touched: the saved session stays readable.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use crate::agentctl::journal::items::{
    ItemRecord, ItemStage, Items, lists_conversation, same_local_worker, worker_session_key,
};
use crate::relock::Relock;

use super::super::AgentControl;
use super::super::host::{HostState, canonical_local_path_key};
use super::super::sessions::TabClose;
use super::super::text::waits;
use super::super::types::{ControlTab, StoredSession, TabStatus, WorktreeRef};
use super::auto::{
    FileStamp, SavedEnding, SavedFiles, WorkerInput, failed_answer, same_worker_session,
    saved_stamp,
};
use crate::agentctl::journal::bots::{BotRecord, BotWorker, WorkerOrigin};
use crate::agentctl::journal::session_fates::{FateState, SessionFate, fate_by};
use crate::sessions::deleted;

/// How long a session kept for a reason that can change (an unlanded worktree, a transcript that could not be read,
/// a row the list did not show yet) waits before it is judged again.
const STORED_RECHECK_MS: f64 = 10.0 * 60_000.0;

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
    lists_conversation(listed, session)
}

/// Whether someone is opening the local saved session `session`, or was refused while its worktree was being removed.
/// No tab holds it then, yet it is theirs: the pass leaves it, and its worktree, until a tab opened and closed again.
fn wanted(session: &str) -> bool {
    deleted::asked(session)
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

// Read each opener once per sweep, off the runtime thread. Its journal outlives the outbox.
type HeldMail = Arc<HashSet<String>>;
pub(super) type Receipts = HashMap<String, HeldMail>;

static STOCK_RECEIPTS: LazyLock<Mutex<SavedFiles<HeldMail>>> = LazyLock::new(Mutex::default);

async fn opener_mail(
    path: String,
    key: &str,
    profile: Option<PathBuf>,
    bot: BotRecord,
) -> HeldMail {
    let stamp = if path.ends_with(".jsonl") {
        saved_stamp(None, &path).await
    } else {
        None
    };
    if let Some(stamp) = stamp
        && let Some(ids) = STOCK_RECEIPTS.relock().get(key, stamp)
    {
        return ids;
    }
    let result = tokio::task::spawn_blocking(move || {
        if path.ends_with(".jsonl") {
            return crate::agent::ipc::saved_session_mail(&path).ok();
        }
        let handle = super::bot_home::stored_native(&profile?, &bot, &path)?;
        crate::agent::ipc::shared_service()
            .registry()
            .persisted_journaled_mail(&handle)
            .ok()
    })
    .await
    .ok()
    .flatten();
    let Some(ids) = result else {
        return HeldMail::default();
    };
    let held: HeldMail = Arc::new(ids.into_iter().collect());
    if let Some(stamp) = stamp {
        STOCK_RECEIPTS
            .relock()
            .keep(key.to_owned(), stamp, held.clone());
    }
    held
}

fn bot_opener<'a>(bot: &'a BotRecord, worker: &'a BotWorker) -> Option<&'a str> {
    let from = worker.opened_by_session.as_deref()?;
    bot.home
        .iter()
        .chain(&bot.sessions)
        .find(|path| same_local_worker(path, from))
        .map(String::as_str)
}

fn legacy_link(bot: &BotRecord, worker: &BotWorker) -> bool {
    worker.origin.is_none() && worker.device.is_none() && bot_opener(bot, worker).is_some()
}

fn automatic_id(session: &str, opener: &str, saved: &SavedEnding) -> Option<String> {
    let ending = &saved.ending;
    if saved.dispatch == 0 || ending.waiting || !ending.replied {
        return None;
    }
    let dispatch = format!("d{}", saved.dispatch);
    let failure;
    let answer = match ending.stop_reason.as_deref() {
        Some(reason @ ("error" | "aborted")) => {
            failure = failed_answer(
                ending.last.as_deref(),
                saved.error_message.as_deref().unwrap_or(reason),
            );
            &failure
        }
        _ => ending.last.as_deref()?,
    };
    let text = super::super::js::cut(answer, super::MESSAGE_MAX_CHARS);
    Some(super::super::messages::report_id(&[
        session, opener, "done", &dispatch, &text,
    ]))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum WorkerLink {
    Spawn,
    Legacy,
    Observed,
    Unknown,
}

impl WorkerLink {
    pub(super) fn candidate(self) -> bool {
        matches!(self, Self::Spawn | Self::Legacy)
    }
}

/// What a stored pass decided for one session.
enum Judged {
    /// Deleted, gone, or never to be touched: not judged again this launch.
    Settled,
    /// Kept for a reason that can change.
    Later,
    /// A tab holds it now (the tab path judges it), someone is opening it, or its owner reopened its item meanwhile:
    /// not this pass's.
    Held,
}

/// The omitted binding must also match when disk care repeats its checks.
/// Closing a tab releases its lane but leaves the current generation on the item.
#[derive(Clone, PartialEq, Eq)]
struct MergedWorker {
    item: String,
    generation: u64,
    session: String,
    tab: String,
    reviews: HashMap<String, ClosedReview>,
}

#[derive(Clone, PartialEq, Eq)]
struct ClosedReview {
    opener: String,
    ids: Vec<String>,
    at: u64,
    stamp: FileStamp,
}

impl MergedWorker {
    fn binding(
        items: &Items,
        receipts: &BuildUsers,
        bot: String,
        session: String,
        mut reviews: HashMap<String, ClosedReview>,
    ) -> Option<Self> {
        let item = items.session_owner(None, &session)?;
        let work = item.work.as_ref()?;
        let tab = work.accepted_tab.as_ref()?;
        if item.bot != bot
            || items.get(&item.id).is_none()
            || item.status != "working"
            || item.stage != Some(ItemStage::Merge)
            || item.wait.is_some()
            || item.question.is_some()
            || work.device.is_some()
            || work.generation == 0
            || work.revoked
            || work.review
            || work.session.as_ref() != Some(&session)
            || tab.is_empty()
            || session.is_empty()
            || crate::agent::journal::is_pending_native_id(&session)
            || items.other_worker_user(item, &[])
            || receipts.damaged_receipts
            || receipts.uses_session(&session)
            || receipts.uses_session(tab)
        {
            return None;
        }
        // As in active_reviews, a cross review follows the current worker's
        // link. A link from a previous generation cannot authorize this one.
        let holder = item.links.iter().position(|link| {
            link.kind == "session" && link.device.is_none() && work.names(&link.target)
        });
        reviews.retain(|name, proof| {
            proof.opener == work.requested_by
                && !work.names(name)
                && holder.is_some_and(|index| {
                    item.links
                        .iter()
                        .position(|link| {
                            link.kind == "session" && link.device.is_none() && link.target == *name
                        })
                        .is_some_and(|review| review > index)
                })
                && !items.session_shared(None, name)
                && proof
                    .ids
                    .iter()
                    .all(|id| !items.revoked_worker(None, id, Some(name)))
        });
        Some(Self {
            item: item.id.clone(),
            generation: work.generation,
            session,
            tab: tab.clone(),
            reviews,
        })
    }
}

/// The bindings disk care must still see unchanged before removing a checkout or its build output.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct BuildUsers {
    pub sessions: HashSet<String>,
    pub(in crate::agentctl::service) worktrees: HashSet<String>,
    pub(in crate::agentctl::service) branches: HashSet<String>,
    pub(in crate::agentctl::service) local_only: Option<HashSet<(String, String)>>,
    pub damaged_receipts: bool,
    merged: Option<MergedWorker>,
}

impl BuildUsers {
    pub fn excepts_merged_worker(&self) -> bool {
        self.merged.is_some()
    }

    /// The pool may know a conversation by id, the saved catalog by journal ref.
    pub fn uses_session(&self, path: &str) -> bool {
        self.sessions.contains(path) || self.sessions.iter().any(|s| Self::same_session(s, path))
    }

    pub fn same_session(a: &str, b: &str) -> bool {
        same_local_worker(a, b) || lists_conversation(a, b) || lists_conversation(b, a)
    }

    /// A local worker's branch can outlive its checkout and its catalog entry.
    pub fn uses_branch(&self, name: &str) -> bool {
        self.branches.contains(name)
            || self
                .local_only
                .as_ref()
                .is_some_and(|owned| !owned.iter().any(|(_, branch)| branch == name))
    }

    /// The files and sessions `item` links to on this computer.
    fn link(&mut self, item: &ItemRecord) {
        for link in &item.links {
            if link.kind == "file" && Path::new(&link.target).is_absolute() {
                self.worktrees.insert(link.target.clone());
            } else if link.kind == "session"
                && !self.merged.as_ref().is_some_and(|worker| {
                    worker.item == item.id
                        && link.device.is_none()
                        && (link.target == worker.session
                            || link.target == worker.tab
                            || worker.reviews.contains_key(&link.target))
                })
                && !item
                    .work
                    .as_ref()
                    .is_some_and(|work| work.device.is_some() && work.names(&link.target))
            {
                self.sessions.insert(link.target.clone());
            }
        }
    }

    fn hold_builds<'a>(&mut self, items: impl Iterator<Item = &'a ItemRecord>) {
        for item in
            items.filter(|item| matches!(item.status.as_str(), "working" | "waiting" | "needs_you"))
        {
            if let Some(work) = item.work.as_ref().filter(|work| work.device.is_none())
                && self
                    .merged
                    .as_ref()
                    .is_none_or(|worker| worker.item != item.id)
            {
                let bound = work.accepted_tab.iter().chain(&work.session);
                self.sessions.extend(bound.cloned());
            }
            self.link(item);
        }
    }

    /// The folders and branches of the local workers whose sessions are held.
    fn locate<'a>(&mut self, bots: impl IntoIterator<Item = &'a BotRecord>) {
        if self.sessions.is_empty() && self.local_only.is_none() {
            return;
        }
        for worker in bots.into_iter().flat_map(|bot| &bot.workers) {
            if let Some(owned) = &mut self.local_only
                && worker.device.is_none()
                && worker.origin == Some(WorkerOrigin::Opened)
                && !worker.cwd.is_empty()
                && let Some(branch) = &worker.branch
                && branch.starts_with("momo/agent/")
            {
                owned.insert((worker.cwd.clone(), branch.clone()));
            }
            if worker.device.is_none() && self.uses_session(&worker.session) {
                self.worktrees.insert(worker.cwd.clone());
                self.branches.extend(worker.branch.iter().cloned());
            }
        }
    }

    pub fn unverified_checkout(&self, path: &str) -> bool {
        self.local_only
            .as_ref()
            .is_some_and(|owned| !owned.iter().any(|(cwd, _)| cwd == path))
    }
}

impl HostState {
    /// A tab can survive a stale receipt, change its id, or be on its way back.
    pub(in crate::agentctl::service) fn holds_local_worker(
        &self,
        tab: &str,
        session: &str,
    ) -> bool {
        wanted(session)
            || deleted::mutating(session, None)
            || self.tabs.iter().any(|open| {
                open.device.is_none()
                    && (open.tab_id == tab || open.former_ids.iter().any(|id| id == tab))
            })
            || held(&self.tabs, None, session, file_key(session).as_deref())
    }
}

/// A receipt alone says nothing about completion. Only corroborate a local
/// deletion for the very same profile, backend, account and saved session.
fn deleted_marker(profile: &Path, row: &serde_json::Value, fate: &SessionFate) -> Option<String> {
    use crate::agent::{
        BackendId,
        worker_scratch::{marker_name, session_key},
    };
    let path = row["path"].as_str()?;
    if fate.state != FateState::Deleted
        || fate.session.device.is_some()
        // A locally stored conversation may be another host's worker.
        // Legacy records without the opener's device cannot rule this out.
        || fate.session.opened_by_device.as_deref() != Some("")
        || fate.session.opened_by_session.as_deref().is_none_or(str::is_empty)
        || fate.session.ids.is_empty()
        || fate.session.path.as_deref() != Some(path)
        || !row["device"].is_null()
        || !row["handoff"].is_null()
        || row["at"].as_f64().is_none_or(|at| at <= 0.0)
    {
        return None;
    }
    let (backend, account) = match &fate.session.native_handle {
        Some(handle)
            if handle.native_id == path
                && !crate::agent::journal::is_pending_native_id(path)
                && serde_json::from_value::<BackendId>(row["backend"].clone()).ok()
                    == Some(handle.backend) =>
        {
            (handle.backend, handle.account_id())
        }
        None if row["backend"].is_null()
            && Path::new(path).is_absolute()
            && path.ends_with(".jsonl") =>
        {
            (BackendId::Omp, None)
        }
        _ => return None,
    };
    Some(marker_name(&session_key(profile, backend, account, path)?))
}

fn scratch_idle(path: &str, ids: &[String], users: &BuildUsers, state: &HostState) -> bool {
    !users.damaged_receipts
        && !users.uses_session(path)
        && !ids.is_empty()
        && ids
            .iter()
            .all(|id| !users.uses_session(id) && !state.holds_local_worker(id, path))
}

impl AgentControl {
    pub fn deleted_scratch(&self, profile: &Path) -> crate::disk::temp_cleanup::worker::Deletions {
        let mut deleted = crate::disk::temp_cleanup::worker::Deletions::new();
        let rows = deleted::list();
        let fates = self.fates();
        if fates.damaged {
            return deleted;
        }
        for row in rows {
            let Some(path) = row["path"].as_str() else {
                continue;
            };
            let Some(fate) = fates.of(path, None) else {
                continue;
            };
            let Some(marker) = deleted_marker(profile, &row, &fate) else {
                continue;
            };
            let path = path.to_owned();
            let handle = fate.session.native_handle.as_ref();
            let backend = handle.map(|h| h.backend);
            let journal = super::super::sessions::native_history_ref(&path, handle);
            let control = self.clone();
            deleted.insert(
                marker,
                Arc::new(move || {
                    let Some(users) = control.checkout_users() else {
                        return false;
                    };
                    let state = control.host.state();
                    state.enabled
                        && scratch_idle(&path, &fate.session.ids, &users, &state)
                        && !control.paired_worker_session(&path)
                        && !control.host.holds(&path, None)
                        && !control.owed_saved(&path, journal.as_deref().unwrap_or(&path))
                        && !journal.as_deref().is_some_and(|id| {
                            control.paired_worker_session(id) || control.host.holds(id, None)
                        })
                        && deleted::deleted_locally(&path, backend)
                        && control.fates().of(&path, None).as_ref() == Some(&fate)
                }),
            );
        }
        deleted
    }

    /// What keeps build output. Waiting for a dependency or an owner decision still holds the item's work. A linked file
    /// can be the only remaining reference to a checkout after a worker's tab and catalog row are gone.
    pub fn build_users(&self) -> Option<BuildUsers> {
        let mut users = self.receipt_users()?;
        users.hold_builds(self.items().all_open());
        users.locate(self.bots().all());
        Some(users)
    }

    /// A review borrows a checkout without acquiring its branch. Require a
    /// matching local spawn, successful close and unchanged saved file. This
    /// never clears a checkout or attests to who typed into that file.
    fn closed_review(
        &self,
        state: &HostState,
        receipts: &BuildUsers,
        path: &str,
        name: &str,
        opener: String,
    ) -> Option<ClosedReview> {
        let fate = {
            let fates = self.fates();
            if fates.damaged {
                return None;
            }
            fates.of(name, None)?
        };
        let child = &fate.session;
        let journal =
            super::super::sessions::native_history_ref(name, child.native_handle.as_ref());
        let saved = journal.as_deref().unwrap_or(name);
        if !state.enabled
            || opener.is_empty()
            || child.hidden
            || child.cwd != path
            || child.opened_by_device.as_deref() != Some("")
            || child.opened_by_session.as_ref() != Some(&opener)
            || fate.state != FateState::Closed
            || fate.by != fate_by::WORKER_DONE
            || !fate.at.is_finite()
            || !scratch_idle(name, &child.ids, receipts, state)
            || [name, saved].iter().any(|id| {
                self.paired_worker_session(id) || self.host.holds(id, None) || deleted::asked(id)
            })
            || self.owed_saved(name, saved)
        {
            return None;
        }
        let stamp = self.stored_worker_stamp(saved)?;
        let modified = stamp
            .1
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_millis();
        if stamp.0 == 0 || modified as f64 > fate.at {
            return None;
        }
        Some(ClosedReview {
            opener,
            ids: fate.session.ids,
            at: fate.at.to_bits(),
            stamp,
        })
    }

    /// Only for the build pass proving the tip integrated under the checkout lock.
    /// A branch name, a session link or the merge stage alone proves no binding.
    pub fn merged_build_users(&self, path: &str, branch: &str) -> Option<BuildUsers> {
        let state = self.host.state();
        let owner = {
            let bots = self.bots();
            let mut matching = bots.linked()?.flat_map(|bot| {
                bot.workers.iter().filter_map(move |worker| {
                    (worker.device.is_none()
                        && worker.cwd == path
                        && worker.branch.as_deref() == Some(branch))
                    .then_some((bot, worker))
                })
            });
            matching
                .next()
                .filter(|(bot, worker)| {
                    matching.next().is_none()
                        && bot.moving.is_none()
                        && worker.origin == Some(WorkerOrigin::Opened)
                        && super::bots::worker_tab(worker, &state.tabs).is_none_or(|tab| {
                            !tab.session_moved
                                && same_worker_session(tab, &worker.session)
                                && tab.cwd == path
                                && tab
                                    .worktree
                                    .as_ref()
                                    .is_some_and(|tree| tree.path == path && tree.branch == branch)
                        })
                })
                .map(|(bot, worker)| {
                    let borrowed: Vec<_> = bot
                        .workers
                        .iter()
                        .filter_map(|review| {
                            if review.device.is_some()
                                || review.cwd != path
                                || review.branch.is_some()
                                || review.origin != Some(WorkerOrigin::Opened)
                            {
                                return None;
                            }
                            Some((review.session.clone(), review.opened_by_session.clone()?))
                        })
                        .collect();
                    (bot.id.clone(), worker.session.clone(), borrowed)
                })
        };
        let mut users = self.receipt_users()?;
        let owner = owner.map(|(bot, session, borrowed)| {
            let reviews = borrowed
                .into_iter()
                .filter_map(|(name, opener)| {
                    let proof = self.closed_review(&state, &users, path, &name, opener)?;
                    Some((name, proof))
                })
                .collect();
            (bot, session, reviews)
        });
        {
            let items = self.items();
            users.merged = owner.and_then(|(bot, session, reviews)| {
                MergedWorker::binding(&items, &users, bot, session, reviews)
            });
            users.hold_builds(items.unfinished());
        }
        users.locate(self.bots().linked()?);
        Some(users)
    }

    /// What keeps a whole checkout and its branch: everything any item that is neither done nor canceled is linked to,
    /// a planned one too (#1337: it had sent its worker's folder to the cleanup). None: the links could not all be
    /// read, and nothing may go.
    pub fn checkout_users(&self) -> Option<BuildUsers> {
        if self.fates().damaged {
            return None;
        }
        let mut users = self.receipt_users()?;
        for item in self.items().unfinished() {
            let bound = item.work.iter().flat_map(|work| work.local_sessions());
            users.sessions.extend(bound.cloned());
            users.link(item);
        }
        users.locate(self.bots().linked()?);
        Some(users)
    }

    fn receipt_users(&self) -> Option<BuildUsers> {
        let mut users = BuildUsers::default();
        let state = self.host.state();
        self.peer_receipts
            .relock()
            .protect_builds(&mut users, &state)?;
        Some(users)
    }

    /// What let a worker's checkout go, for the record of deleted folders: how its item ended, else its own close.
    pub(in crate::agentctl::service) fn removal_trigger(
        &self,
        session: Option<&str>,
    ) -> &'static str {
        let items = self.items();
        let item = session.and_then(|session| items.worked_for(session).last());
        match item.map(|(item, _)| item.status.as_str()) {
            Some("done") => "item-done",
            Some("canceled") => "item-canceled",
            _ => "worker-closed",
        }
    }

    /// The local paths an active item can still name without a live tab. Missing records add no hold. A paired
    /// worker's item is on another host, so its local checkout stays while that host holds the session.
    pub fn working_folders(
        &self,
        users: &BuildUsers,
        catalog: &[serde_json::Value],
    ) -> HashSet<String> {
        let mut folders = users.worktrees.clone();
        let sessions = &users.sessions;
        if sessions.is_empty() {
            return folders;
        }
        for row in catalog {
            if row["path"]
                .as_str()
                .is_some_and(|path| users.uses_session(path))
                && let Some(cwd) = row["cwd"].as_str()
            {
                folders.insert(cwd.to_owned());
            }
        }
        let fates = self.fates();
        for session in sessions {
            if let Some(fate) = fates.of(session, None).or_else(|| fates.find(session))
                && fate.session.device.is_none()
            {
                folders.insert(fate.session.cwd);
            }
        }
        folders.retain(|cwd| !cwd.is_empty());
        folders
    }

    /// The workers a gone opener left (its tab closed, or not back since a relaunch) whose items are over: nobody else
    /// would ever close them. Resting ones close as an orphan's children do, and their checkouts are checked by the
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
        self.close_retired(children, None).await;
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
        let now = self.now();
        let due = {
            let mut mem = self.mem();
            let due = now >= mem.archive_after;
            if due {
                mem.archive_after = now + STORED_RECHECK_MS;
            }
            due
        };
        self.retire_stored_with_archive(due).await;
    }

    /// The workers a relaunch brought back without their opener: the pool keeps that an agent's open made the tab
    /// (`agent_worker`) but names no opener until the bot's chat is back, so no opener's pass reaches them, and a bot
    /// whose chat stays closed left them for good. Those whose items are over close here, judged as `retire_orphaned`
    /// judges a restored one, and their checkouts are checked by the stored pass afterwards.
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
                    !tab.auto_closable
                        && if tab.agent_worker {
                            state.parent_of(&tab.tab_id).is_none()
                        } else {
                            tab.status == TabStatus::Asleep
                                && tab.device.is_none()
                                && tab.bot_chat_id.is_none()
                                && tab.last_run.is_none()
                                && tab.close_turn.as_ref().is_some_and(|turn| turn.turn == 0)
                                && tab.opened_by_session.is_some()
                                && !tab.former_ids.is_empty()
                        }
                })
                .cloned()
                .collect()
        };
        let children = self
            .retirable(candidates, |now| now.agent_worker && !now.auto_closable)
            .await;
        if !children.is_empty() {
            self.close_retired(children, None).await;
        }
    }

    /// Local, read-only gates shared by the sweep and folder diagnostics.
    fn retirement_hold(&self, tab: &ControlTab) -> Option<&'static str> {
        if tab.busy
            || tab.setup_pending
            || tab.resuming
            || tab.recovering()
            || !matches!(
                tab.status,
                TabStatus::Ready | TabStatus::Asleep | TabStatus::Error | TabStatus::Exited
            )
        {
            Some("working or recovering")
        } else if waits(tab) || tab.cut_off.is_some() {
            Some("waiting or interrupted")
        } else if tab.looked || tab.viewing {
            Some("in view")
        } else if tab.user_touched {
            Some("protected input")
        } else if tab.hidden || tab.session_moved {
            Some("hidden or moved")
        } else if !self.children_of(&tab.tab_id).is_empty() {
            Some("open children")
        } else if self.owed(tab) {
            Some("pending delivery")
        } else {
            None
        }
    }

    /// Which of the worker tabs `candidates` a retirement may close: resting as the tab path's auto-close requires
    /// (`auto_close_pass`), their items over, and, for one a relaunch brought back, nobody's typing in the saved
    /// transcript. `standing` reads whether a tab still stands as it did (`moved_from`) once that read is back.
    async fn retirable(
        &self,
        candidates: Vec<ControlTab>,
        standing: impl Fn(&ControlTab) -> bool + Copy,
    ) -> Vec<(String, &'static str)> {
        let now = self.now();
        let mut children = Vec::new();
        let mut receipts = Receipts::new();
        for tab in candidates {
            // `close_orphans` asks part of this again as it closes; the rest is the tab path's own.
            if self.retirement_hold(&tab).is_some() {
                continue;
            }
            if !tab.agent_worker && !tab.auto_closable {
                self.close_legacy_worker(&tab).await;
                continue;
            }
            if self.unlinked_bot_worker(&tab) {
                if let Some(by) = self.transcript_spares(&tab, now, &mut receipts).await {
                    self.retire_unlinked_orphan(&tab, by).await;
                }
                continue;
            }
            if self.worker_item_finished(&tab) != Some(true) {
                continue;
            }
            let Some(by) = self.transcript_spares(&tab, now, &mut receipts).await else {
                continue;
            };
            // Main's state may have moved while the transcript was read: a later pass judges what it shows then.
            if self.moved_from(&tab, standing) {
                continue;
            }
            children.push((tab.tab_id, by));
        }
        children
    }

    /// Before agentOpened (v0.12), layouts saved the opener session and the
    /// original tab id. A manual reopen of the same file lacks that tab id.
    /// Require the actual assignment and its exact terminal report, never a link.
    async fn close_legacy_worker(&self, tab: &ControlTab) {
        let (Some(path), Some(opener)) = (
            tab.session_path.as_deref(),
            tab.opened_by_session.as_deref(),
        ) else {
            return;
        };
        let bound = || {
            let items = self.items();
            let mut bindings = items.worked_for(path);
            let Some((item, true)) = bindings.next() else {
                return false;
            };
            bindings.next().is_none()
                && item.status == "done"
                && item.question.is_none()
                && item.work.as_ref().is_some_and(|work| {
                    work.device.is_none()
                        // The layout can name the journal while the item names the conversation.
                        && work.session.as_deref().is_some_and(|id| {
                            same_worker_session(tab, id) && items.worker_session_finished(None, id)
                        })
                        && work.requested_by == opener
                        && work
                            .accepted_tab
                            .as_ref()
                            .is_some_and(|id| tab.former_ids.contains(id))
                })
        };
        if path.is_empty()
            || opener.is_empty()
            || same_worker_session(tab, opener)
            || !bound()
            || self.mailbox.knows(&tab.tab_id)
            || self.bots().all().iter().any(|bot| {
                bot.home
                    .iter()
                    .chain(&bot.sessions)
                    .any(|id| same_worker_session(tab, id))
            })
        {
            return;
        }
        let saved = self.saved_ending(tab).await;
        if !saved.assigned_first
            || saved.input().protected()
            || saved.ending.waiting
            || !self.items().worker_reported(path, |sender, receiver, id| {
                automatic_id(sender, receiver, &saved).as_deref() == Some(id)
            })
            || !bound()
            || self.mailbox.knows(&tab.tab_id)
            || self.owed(tab)
            || !self.children_of(&tab.tab_id).is_empty()
            || self.moved_from(tab, |now| {
                !now.agent_worker
                    && !now.auto_closable
                    && !now.looked
                    && !now.resuming
                    && now.bot_chat_id.is_none()
                    && now.former_ids == tab.former_ids
                    && now.opened_by_session == tab.opened_by_session
            })
        {
            return;
        }
        let state = self.host.state();
        if let Some(parent) = state.parent_of(&tab.tab_id)
            && !state.tabs.iter().any(|t| {
                t.tab_id == parent
                    && t.device.is_none()
                    && t.session_path.as_deref() == Some(opener)
            })
        {
            return;
        }
        drop(state);
        let Some(_mark) = self.mark_closing(&tab.tab_id) else {
            return;
        };
        if matches!(
            self.close_resting_child(&tab.tab_id, tab).await,
            Ok(TabClose::Closed)
        ) {
            self.fates().closed(
                self.fated(tab, Some((opener, ""))),
                saved.closed_by(fate_by::AUTO_CLOSE),
            );
        }
    }

    /// The pool's original worker flag survives older bot records. Never treat a hand as a spawn.
    pub(super) fn unlinked_bot_worker(&self, tab: &ControlTab) -> bool {
        tab.agent_worker
            && tab.device.is_none()
            && self.worker_item_finished(tab).is_none()
            && !super::worker_opener::has_live_opener(&self.host.state(), &tab.tab_id)
            && self.worker_link(tab).candidate()
    }

    pub(super) fn worker_link(&self, tab: &ControlTab) -> WorkerLink {
        let bots = self.bots();
        let mut link = WorkerLink::Unknown;
        for bot in bots.all() {
            for worker in &bot.workers {
                if worker.device != tab.device || !same_worker_session(tab, &worker.session) {
                    continue;
                }
                if self.worker_opened_by_bot(bot, worker) {
                    return WorkerLink::Spawn;
                }
                if tab.agent_worker && legacy_link(bot, worker) {
                    link = WorkerLink::Legacy;
                } else if link == WorkerLink::Unknown {
                    link = WorkerLink::Observed;
                }
            }
        }
        link
    }

    // An old link can be a hand or a reopen. A tool result alone does not identify its receiver.
    // Hash the original wire spellings, after checking the paths identify the same local files.
    pub(super) async fn retirement_delivery(
        &self,
        session: &str,
        saved: &SavedEnding,
        receipts: &mut Receipts,
    ) -> bool {
        if saved.ending.waiting || saved.input().protected() || !saved.ending.replied {
            return false;
        }
        let mut candidates = Vec::new();
        {
            let bots = self.bots();
            let mut linked = false;
            for bot in bots.all() {
                for worker in &bot.workers {
                    if worker.device.is_some() || !same_local_worker(&worker.session, session) {
                        continue;
                    }
                    linked = true;
                    if worker.origin == Some(WorkerOrigin::Opened) && saved.ending.delivered {
                        return true;
                    }
                    if !matches!(worker.origin, None | Some(WorkerOrigin::Opened)) {
                        continue;
                    }
                    let Some(opener) = bot_opener(bot, worker) else {
                        continue;
                    };
                    let mut ids = HashSet::new();
                    for sender in [&worker.session[..], session] {
                        for receiver in [
                            worker.opened_by_session.as_deref().unwrap_or(opener),
                            opener,
                        ] {
                            if let Some(id) = automatic_id(sender, receiver, saved) {
                                ids.insert(id);
                            }
                        }
                    }
                    if ids.is_empty() {
                        continue;
                    }
                    if self
                        .host
                        .outbox()
                        .is_some_and(|outbox| ids.iter().any(|id| outbox.delivered_done_id(id)))
                    {
                        return true;
                    }
                    candidates.push((bot.id.clone(), opener.to_owned(), ids));
                }
            }
            if !linked && saved.ending.delivered {
                return true;
            }
        }
        if self.items().worker_reported(session, |sender, opener, id| {
            automatic_id(sender, opener, saved).as_deref() == Some(id)
        }) {
            return true;
        }
        for (bot_id, opener, ids) in candidates {
            let key = worker_session_key(None, &opener);
            let held = if let Some(held) = receipts.get(&key) {
                held
            } else {
                let (profile, bot) = {
                    let bots = self.bots();
                    let Some(bot) = bots.find(&bot_id) else {
                        continue;
                    };
                    (bots.profile().map(Path::to_owned), bot.clone())
                };
                let held = opener_mail(opener, &key, profile, bot).await;
                receipts.entry(key).or_insert(held)
            };
            if !held.is_disjoint(&ids) {
                return true;
            }
        }
        false
    }

    fn stored_finished(&self, session: &str, saved: &SavedEnding) -> bool {
        let status = self.items().worker_session_status(None, session);
        status.unwrap_or_else(|| {
            self.bots().all().iter().any(|bot| {
                bot.workers.iter().any(|worker| {
                    worker.device.is_none()
                        && same_local_worker(&worker.session, session)
                        && (self.worker_opened_by_bot(bot, worker)
                            // Before origin was saved, require a bot's own link, a first agent
                            // assignment and a verified delivery. No plain session link qualifies.
                            || (saved.assigned_first && legacy_link(bot, worker)))
                })
            })
        })
    }

    /// Read the same whole transcript as retirement, including earlier launches.
    /// A live typing mark wins even when the catalog has not caught up yet.
    pub(in crate::agentctl::service) async fn work_facts(
        &self,
        tab: Option<&ControlTab>,
        row: &StoredSession,
    ) -> String {
        let session = tab
            .and_then(|tab| tab.session_path.as_deref())
            .unwrap_or(&row.path);
        let worked: Vec<(String, u32, String)> = {
            let items = self.items();
            let worked = items.worked_for(session).map(|(item, finished)| {
                let held = item.status == "canceled" && !finished;
                let held = if held { ", worker not released" } else { "" };
                let status = format!("{}{held}", item.status);
                (item.bot.clone(), item.number, status)
            });
            worked.collect()
        };
        let mut items: Vec<String> = {
            let bots = self.bots();
            let line = |(bot, number, status): &(String, u32, String)| {
                let bot = bots.find(bot).map_or("a deleted bot", |bot| &bot.name);
                format!("item #{number} of {bot} is {status}")
            };
            worked.iter().map(line).collect()
        };
        if items.is_empty() {
            items.push("no item binding".into());
        }
        let saved = match tab {
            Some(tab) if tab.user_touched => None,
            Some(tab) => Some(self.saved_ending(tab).await),
            None => Some(self.stored_ending(row).await),
        };
        let input = saved
            .as_ref()
            .map_or(WorkerInput::Protected, SavedEnding::input);
        let reason = match input {
            WorkerInput::Protected => Some("protected input"),
            WorkerInput::Unknown => Some("history unavailable"),
            WorkerInput::Automated => tab.and_then(|tab| self.retirement_hold(tab)).or_else(|| {
                let ending = &saved.as_ref()?.ending;
                if ending.waiting {
                    Some("waiting for a response")
                } else if !ending.replied {
                    Some("last request unanswered")
                } else {
                    None
                }
            }),
        };
        if let Some(reason) = reason {
            items.insert(0, format!("auto-close blocked ({reason})"));
        }
        let typed = match input {
            WorkerInput::Protected => "the user typed into it",
            WorkerInput::Automated => "the user typed nothing into it",
            WorkerInput::Unknown => "whether the user typed into it is not known",
        };
        items.push(typed.into());
        items.join("; ")
    }

    async fn stored_ending(&self, row: &StoredSession) -> SavedEnding {
        let messages = self.host.stored_messages(row).await.unwrap_or_default();
        self.worker_ending(Some(&row.path), messages)
    }

    /// Use the same local catalog path and whole transcript as work_facts.
    /// A missing or changing transcript never clears a checkout for removal.
    pub async fn stored_worker_input(&self, path: &str) -> WorkerInput {
        let Some(stamp) = self.stored_worker_stamp(path) else {
            return WorkerInput::Unknown;
        };
        let row = StoredSession {
            id: path.into(),
            path: path.into(),
            ..Default::default()
        };
        let saved = self.stored_ending(&row).await;
        if self.stored_worker_stamp(path) != Some(stamp) {
            return WorkerInput::Unknown;
        }
        saved.input()
    }

    /// What the saved session's transcript is now: any change of it is a turn somebody had there since, the person's
    /// too, though its tab is closed again by now. None: no file of this computer that can be read. Quick, never waits:
    /// the last check before checkout removal.
    pub fn stored_worker_stamp(&self, path: &str) -> Option<FileStamp> {
        let file = crate::sessions::transcript_file(self.bots().profile(), path)?;
        let meta = std::fs::symlink_metadata(file)
            .ok()
            .filter(|meta| meta.is_file() && !crate::fs::disk::linked(meta))?;
        Some((meta.len(), meta.modified().ok()?))
    }

    /// Whether a message is still owed to the saved session, by either of its names.
    fn owed_saved(&self, session: &str, path: &str) -> bool {
        self.send_outbox.as_ref().is_some_and(|outbox| {
            !outbox.owed_to(session, None).is_empty() || !outbox.owed_to(path, None).is_empty()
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
    async fn transcript_spares(
        &self,
        tab: &ControlTab,
        now: f64,
        receipts: &mut Receipts,
    ) -> Option<&'static str> {
        let path = tab.session_path.clone()?;
        let key = (tab.device.clone(), path);
        if self
            .mem()
            .stored_judged
            .get(&key)
            .is_some_and(|at| *at > now)
        {
            return None;
        }
        let saved = self.saved_ending(tab).await;
        let kept = if saved.empty {
            now + STORED_RECHECK_MS
        } else if saved.input().protected() {
            f64::INFINITY
        } else if !self.retirement_delivery(&key.1, &saved, receipts).await {
            now + STORED_RECHECK_MS
        } else {
            return Some(saved.closed_by(fate_by::ORPHAN));
        };
        self.mem().stored_judged.insert(key, kept);
        None
    }

    fn archive_candidates(&self, only: Option<&str>) -> Vec<SessionFate> {
        use crate::agentctl::journal::call_journal::recorded_opener;

        let closes = {
            let fates = self.fates();
            if fates.damaged {
                return vec![];
            }
            let mut seen = HashSet::new();
            fates
                .local_closes()
                .rev()
                .filter(|f| {
                    let session = &f.session;
                    let path = session.path.as_deref().unwrap_or_default();
                    only.is_none_or(|wanted| path == wanted)
                        && seen.insert(path)
                        && !session.hidden
                        && f.state == FateState::Closed
                        && matches!(f.by.as_str(), fate_by::WORKER_DONE | fate_by::AUTO_CLOSE)
                })
                .cloned()
                .collect::<Vec<_>>()
        };
        if closes.iter().all(|f| f.throwaway) {
            return closes;
        }
        let calls = self.calls();
        let openers = calls
            .as_ref()
            .map(|c| c.local_tab_openers())
            .unwrap_or_default();
        let tabs = calls
            .as_ref()
            .map(|c| c.throwaway_tabs())
            .unwrap_or_default();
        closes
            .into_iter()
            .filter(|f| {
                let session = &f.session;
                f.throwaway
                    || (session.opened_by_device.as_deref() == Some("")
                        && session.opened_by_session.is_some()
                        && recorded_opener(&openers, session.ids.iter().map(String::as_str))
                            == session.opened_by_session.as_deref()
                        && session.ids.iter().any(|id| tabs.contains(id.as_str())))
            })
            .collect()
    }

    fn archive_idle(&self, fate: &SessionFate, row: &StoredSession) -> bool {
        let session = &fate.session;
        let Some(path) = session.path.as_deref() else {
            return false;
        };
        let state = self.host.state();
        if !state.enabled
            || self.fates().of(path, None).as_ref() != Some(fate)
            || self.owed_saved(path, &row.path)
            || [path, &row.path].into_iter().any(|name| {
                wanted(name)
                    || held(&state.tabs, None, name, file_key(name).as_deref())
                    || state.deleted_at_path(name, None).is_some()
            })
        {
            return false;
        }
        let items = self.items();
        items.worker_item_finished(
            None,
            "",
            &session.ids,
            Some(path),
            |saved| same_local_worker(saved, path) || lists_conversation(&row.path, saved),
            |_| false,
        ) != Some(false)
            && !items
                .worked_for(&row.path)
                .any(|(item, finished)| item.is_open() || !finished)
            && !session
                .ids
                .iter()
                .map(String::as_str)
                .chain([path, &row.path])
                .any(|id| items.session_in_use(None, id))
    }

    /// A close receipt proves collection. Recheck the entire saved history and
    /// live ownership because a person may have resumed the worker since then.
    pub(super) async fn archive_throwaways(&self, only: Option<&str>) {
        let Some(file) = self.host.state().prefs_file.clone() else {
            return;
        };
        let candidates = self.archive_candidates(only);
        if candidates.is_empty() {
            return;
        }
        let Ok(sidebar) = crate::prefs::get(&file, "sidebar") else {
            return;
        };
        let prefs = sidebar.unwrap_or_default();
        let skip: HashSet<_> = ["archivedSessions", "restoredSessions"]
            .iter()
            .flat_map(|k| prefs[*k].as_array().into_iter().flatten())
            .filter_map(|v| v.as_str())
            .collect();
        let Ok(listed) = self.host.listed_rows(None, None, false).await else {
            return;
        };
        // An archive is keyed only by id. Ambiguous ids could hide a second conversation.
        // A hosted lane can exist before its tab has a window or a summary.
        let mut seen = HashSet::new();
        let mut blocked = HashSet::new();
        for row in &listed {
            if !seen.insert(&row.id) || row.held_on_host {
                blocked.insert(row.id.clone());
            }
        }
        let rows = self.host.state().stored_rows(None, None, listed);
        for fate in candidates {
            let Some(path) = fate.session.path.as_deref() else {
                continue;
            };
            let journal = super::super::sessions::native_history_ref(
                path,
                fate.session.native_handle.as_ref(),
            );
            let mut matches = rows.iter().filter(|row| {
                journal.as_ref().map_or_else(
                    || {
                        same_local_worker(&row.path, path)
                            || (!path.ends_with(".jsonl") && lists_conversation(&row.path, path))
                    },
                    |reference| reference == &row.path,
                )
            });
            let Some(row) = matches.next() else {
                continue;
            };
            if matches.next().is_some()
                || row.id.is_empty()
                || blocked.contains(&row.id)
                || skip.contains(row.id.as_str())
                || row.hidden
                || row.bot_chat_id.is_some()
                || row.history_only
                || row.tab_id.is_some()
                || row.elsewhere.is_some()
                || !matches!(row.status.as_str(), "complete" | "idle" | "unknown")
                || !self.archive_idle(&fate, row)
            {
                continue;
            }
            let Some(stamp) = self.stored_worker_stamp(&row.path) else {
                continue;
            };
            let messages = self.host.stored_messages(row).await.unwrap_or_default();
            let saved = self.worker_ending(Some(path), messages);
            if saved.input().protected()
                || !saved.ending.replied
                || saved.ending.waiting
                || saved.closed_by("") != fate_by::WORKER_DONE
                || self.stored_worker_stamp(&row.path) != Some(stamp)
                || !self.archive_idle(&fate, row)
            {
                continue;
            }
            if let Err(error) = crate::prefs::ipc::archive_worker(&file, &row.id) {
                eprintln!("[auto-close] could not archive worker: {}", error.message);
            }
        }
    }

    /// Reclaim eligible checkouts of saved workers that no tab holds, keeping their journals. Run on every sweep and after
    /// `momo_item done`/`cancel`. One pass at a time; a call during a pass runs it again after.
    pub async fn retire_stored_workers(&self) {
        self.retire_stored_with_archive(true).await;
    }

    async fn retire_stored_with_archive(&self, mut archive: bool) {
        {
            let mut mem = self.mem();
            if mem.retiring_stored.0 {
                mem.retiring_stored.1 = true;
                return;
            }
            mem.retiring_stored = (true, false);
        }
        loop {
            if archive {
                self.archive_throwaways(None).await;
            }
            archive = true;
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
            // Repeated reviews join beside the holder. Neither a manual link nor a handoff is a spawn.
            let spawned: Vec<_> = self
                .bots()
                .all()
                .iter()
                .flat_map(|bot| {
                    bot.workers.iter().filter(move |w| {
                        w.device.is_none()
                            && (w.origin == Some(WorkerOrigin::Opened) || legacy_link(bot, w))
                    })
                })
                .map(|w| w.session.clone())
                .collect();
            let finished = self.items().retirement_candidates(spawned.into_iter());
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
                    ) && !(device.is_none() && wanted(session))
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
                    let mut receipts = Receipts::new();
                    for (device, session) in local {
                        let verdict = self.retire_stored(&rows, &session, &mut receipts).await;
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
        let mut mem = self.mem();
        // One due again is judged like one never seen.
        mem.stored_judged.retain(|_, at| *at > now);
        mem.stored_judged.extend(judged);
    }

    /// One finished worker's saved session on this computer.
    async fn retire_stored(
        &self,
        rows: &[StoredSession],
        session: &str,
        receipts: &mut Receipts,
    ) -> Judged {
        let session_file = file_key(session);
        let isolated;
        let (row, history) = match rows
            .iter()
            .find(|row| lists(&row.path, session, session_file.as_deref()))
        {
            Some(row) => (row, None),
            None => {
                let read = self.stored_worker_stamp(session);
                let Some((row, messages)) =
                    crate::sessions::ipc::isolated_worker_row(session).await
                else {
                    return Judged::Later;
                };
                isolated = row;
                (&isolated, Some((messages, read)))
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
        // Only a checkout can be reclaimed. Retained journals outlive the
        // in-memory verdicts, so rule out other folders before reading them.
        if row.cwd.is_empty() {
            return Judged::Settled;
        }
        let Some(root) = linked_root(Path::new(&row.cwd)) else {
            return Judged::Settled;
        };
        // Keep the original stamp across the account lookup and checkout checks.
        let read = history
            .as_ref()
            .map_or_else(|| self.stored_worker_stamp(&row.path), |(_, read)| *read);
        if !crate::git::momo_made_below(&self.momo_home, &root).await {
            return Judged::Settled;
        }
        // The person's own prompt anywhere in it keeps it, as it keeps a tab (`noteUserPrompt`). A transcript that
        // cannot be read proves nothing.
        let messages = match history {
            Some((messages, _)) => messages.await.unwrap_or_default(),
            None => self.host.stored_messages(row).await.unwrap_or_default(),
        };
        if messages.is_empty() {
            return Judged::Later;
        }
        let saved = self.worker_ending(Some(session), messages);
        if saved.input().protected() {
            return Judged::Settled;
        }
        let finished = || self.stored_finished(session, &saved);
        // A catalog path may be the original spelling on the wire. Native journal refs
        // still use the provider conversation id recorded by the worker.
        let sender = if session_file.is_some() {
            row.path.as_str()
        } else {
            session
        };
        if !finished()
            || !self.retirement_delivery(sender, &saved, receipts).await
            || self.owed_saved(session, &row.path)
        {
            return Judged::Later;
        }
        // Its owner may have reopened the item, or someone the session, while the transcript was read, and again while
        // git was asked. An open that the removal refused leaves no tab for `held` to find, and neither does one that was
        // closed again: its transcript tells.
        let kept = || {
            !finished()
                || wanted(session)
                || wanted(&row.path)
                || self.stored_worker_stamp(&row.path) != read
        };
        if kept() {
            return Judged::Held;
        }
        let checkout = self.retire_stored_checkout(session, row, &root, read, || !kept());
        if !checkout.await {
            return Judged::Later;
        }
        if kept() {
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
        // A settled checkout needs no more work this launch. Its journal
        // remains readable, including through the opener's closed-child record.
        Judged::Settled
    }

    /// Whether the session's folder lets it go. Only a worktree Momo made (`momo_made_below`) goes with it, and only
    /// as git removes a landed and clean one (the tab path's `removeSafeWorktree`, never `--force`); while another
    /// open tab works in it, or git cannot read it now, it stays and so does the session. Any other folder (none, a
    /// plain one, a main checkout, the person's own linked worktree) is never touched: the session stays readable.
    /// `free`: whether the item is still over and nobody opens the session, asked again just before git removes anything.
    /// `read`: the transcript as it was judged.
    async fn retire_stored_checkout(
        &self,
        session: &str,
        row: &StoredSession,
        root: &Path,
        read: Option<FileStamp>,
        free: impl Fn() -> bool,
    ) -> bool {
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
        // A review can borrow the holder’s folder. Its spawn authorizes only its own branch.
        let assigned = self.items().worker_session_finished(None, session);
        if !assigned
            && !self
                .bots()
                .all()
                .iter()
                .flat_map(|bot| &bot.workers)
                .any(|w| {
                    w.device.is_none()
                        && matches!(w.origin, None | Some(WorkerOrigin::Opened))
                        && same_local_worker(&w.session, session)
                        && w.branch.as_ref() == Some(&worktree.branch)
                })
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
        if in_use || !free() {
            return false;
        }
        let trigger = self.removal_trigger(Some(session));
        let removed = match self
            .host
            .remove_safe_worktree(&worktree, None, Some(&row.path), None, trigger)
            .await
        {
            Ok(removed) => removed.is_some(),
            Err(error) => {
                eprintln!("[auto-close] kept {}: {}", worktree.path, error.message());
                false
            }
        };
        if !removed && assigned && free() {
            let control = self.clone();
            let (session, path) = (session.to_owned(), row.path.clone());
            self.reclaim_checkout(worktree, None, move || {
                control.items().worker_session_finished(None, &session)
                    && !wanted(&session)
                    && !wanted(&path)
                    && !held(&control.host.state().tabs, None, &session, None)
                    && !control.owed_saved(&session, &path)
                    && read.is_some()
                    && control.stored_worker_stamp(&path) == read
            });
        }
        removed
    }

    /// The worker at rest in `tab` keeps its checkout (its branch is not landed here, or it holds local changes). Once
    /// its item is done or canceled, the desktop can reclaim idle output even after the person used the tab.
    pub(super) fn reclaim_finished(&self, tab: &ControlTab) {
        let Some(tree) = tab.worktree.as_ref().filter(|_| tab.device.is_none()) else {
            return;
        };
        if self.left_finished(tab) {
            let (control, own) = (self.clone(), tab.clone());
            let still = move || control.left_finished(&own);
            self.reclaim_checkout(tree.reference(), Some(tab), still);
        }
    }

    /// Previous input protects the tab and its files. A new turn, new input or pending delivery stops this pass too.
    fn left_finished(&self, tab: &ControlTab) -> bool {
        !tab.looked
            && !tab.busy
            && !tab.resuming
            && self.worker_item_finished(tab) == Some(true)
            && !self.owed(tab)
            && !self.turn_changed(tab, |now| {
                now.auto_closable
                    && !now.looked
                    && !now.resuming
                    && now.user_touched == tab.user_touched
            })
    }

    /// Asks this computer to drop the build output and dependencies of a finished worker's checkout (`tab`: the worker's
    /// own, still open). One that something uses now is asked again later; its files, commits and branch stay either way.
    /// Deleting takes a while, and neither the item's close nor the pass waits for it. `still`: whether all that made
    /// the checkout free holds, asked until the folders are out of it (`crate::reclaim`).
    fn reclaim_checkout(
        &self,
        worktree: WorktreeRef,
        tab: Option<&ControlTab>,
        still: impl Fn() -> bool + Send + Sync + 'static,
    ) {
        let now = self.now();
        let turn = tab.and_then(|tab| tab.close_turn.clone());
        let known = (turn.clone(), now + STORED_RECHECK_MS);
        {
            let mut mem = self.mem();
            let due = mem.reclaim_after.get(&worktree.path);
            if due.is_some_and(|(asked, after)| *asked == turn && *after > now) {
                return;
            }
            mem.reclaim_after.insert(worktree.path.clone(), known);
        }
        let (control, tab) = (self.clone(), tab.cloned());
        tokio::spawn(async move {
            let ask = crate::reclaim::Ask::begin(still);
            match control
                .host
                .reclaim_worktree(&worktree, tab.as_ref(), &ask)
                .await
            {
                // A successful move can leave other outputs behind. Keep the
                // finite recheck installed above even on a partial success.
                Ok(true) => crate::disk::invalidate_usage(),
                Ok(false) => {}
                Err(error) => eprintln!(
                    "[auto-close] kept the build output of {}: {}",
                    worktree.path,
                    error.message()
                ),
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::auto::tests::{append, boss, saved_file, saved_reads, saved_rig};
    use crate::agentctl::service::types::ControlTab;

    #[test]
    fn worker_scratch_deleted_native_receipt_is_account_and_backend_specific() {
        use crate::agent::{BackendId, ProviderCliKind, ResumeHandle, worker_scratch::marker_name};
        use crate::agentctl::journal::session_fates::parse_fate;
        let profile = tempfile::tempdir().unwrap();
        let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
        let mut handle = ResumeHandle::new(backend, "thread");
        handle.set_account_id("account");
        let mut row = json!({"path":"thread", "at":1, "backend":backend});
        let fate = parse_fate(&json!({"state":"deleted","path":"thread","ids":["kid"],
            "nativeHandle":handle,"openedBySession":"opener","openedByDevice":""}))
        .unwrap();
        let key = json!([profile.path(), backend, "account", "thread"]).to_string();
        assert_eq!(
            super::deleted_marker(profile.path(), &row, &fate),
            Some(marker_name(&key))
        );
        row["backend"] = json!(BackendId::ProviderCli(ProviderCliKind::ClaudeCode));
        assert!(super::deleted_marker(profile.path(), &row, &fate).is_none());
    }

    #[test]
    fn worker_scratch_requires_local_deletion_and_no_remaining_users() {
        use crate::agent::{BackendId, worker_scratch::marker_name};
        use crate::agentctl::journal::session_fates::parse_fate;
        let profile = tempfile::tempdir().unwrap();
        let path = profile.path().join("kid.jsonl");
        let path = path.to_str().unwrap();
        let mut row = json!({"path":path, "at":1});
        let mut fate = parse_fate(&json!({"state":"closed","path":path,"ids":["kid"]})).unwrap();
        let marker = |row: &serde_json::Value, fate: &super::SessionFate| {
            super::deleted_marker(profile.path(), row, fate)
        };
        assert!(marker(&row, &fate).is_none());
        fate.session.opened_by_session = Some("opener".into());
        fate.session.opened_by_device = Some(String::new());
        assert!(marker(&row, &fate).is_none());
        fate.state = super::FateState::Deleted;
        for device in [None, Some("other".into())] {
            fate.session.opened_by_device = device;
            assert!(marker(&row, &fate).is_none());
        }
        fate.session.opened_by_device = Some(String::new());
        let key = json!([profile.path(), BackendId::Omp, null, path]).to_string();
        assert_eq!(marker(&row, &fate), Some(marker_name(&key)));
        row["handoff"] = json!({"id":"transfer"});
        assert!(marker(&row, &fate).is_none());
        row["handoff"] = json!(null);
        row["device"] = json!("elsewhere");
        assert!(marker(&row, &fate).is_none());
        let ids = &fate.session.ids;
        let mut users = super::BuildUsers::default();
        let mut state = super::HostState::default();
        assert!(super::scratch_idle(path, ids, &users, &state));
        users.sessions.insert("kid".into());
        assert!(!super::scratch_idle(path, ids, &users, &state));
        users.sessions.clear();
        users.sessions.insert(path.to_owned());
        assert!(!super::scratch_idle(path, ids, &users, &state));
        users.sessions.clear();
        let mut tab: ControlTab = serde_json::from_value(boss()).unwrap();
        tab.session_path = Some(path.to_owned());
        state.tabs.push(tab);
        assert!(!super::scratch_idle(path, ids, &users, &state));
    }

    #[tokio::test]
    async fn unchanged_opener_files_reuse_receipts_across_sweeps_until_append() {
        let file = saved_file("receipts");
        let read = async |path: String| {
            let key = super::worker_session_key(None, &path);
            super::opener_mail(path, &key, None, Default::default()).await
        };
        let path = file.to_string_lossy().into_owned();
        let alias = file
            .parent()
            .unwrap()
            .join(".")
            .join(file.file_name().unwrap());
        let first = read(alias.to_string_lossy().into_owned()).await;
        assert!(std::sync::Arc::ptr_eq(&first, &read(path.clone()).await));
        append(&file);
        assert!(!std::sync::Arc::ptr_eq(&first, &read(path).await));
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }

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
        assert!(
            control
                .transcript_spares(&tab, 1.0, &mut Default::default())
                .await
                .is_some()
        );
        assert!(
            control
                .transcript_spares(&tab, 1.0, &mut Default::default())
                .await
                .is_some()
        );
        assert_eq!(saved_reads(&asked), 1, "the same file is not read again");
        append(&file);
        assert!(
            control
                .transcript_spares(&tab, 1.0, &mut Default::default())
                .await
                .is_some()
        );
        assert_eq!(saved_reads(&asked), 2, "a written file is read again");

        let mut remote = worker;
        remote["device"] = json!("dev-1");
        let remote: ControlTab = serde_json::from_value(remote).unwrap();
        control
            .transcript_spares(&remote, 1.0, &mut Default::default())
            .await;
        control
            .transcript_spares(&remote, 1.0, &mut Default::default())
            .await;
        assert_eq!(
            saved_reads(&asked),
            4,
            "another computer's file is asked for each time"
        );
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }
}
