//! The review board of the sessions an opener started: `#reviewItem`, `reviewItems`, `review`, `familyEdits` with
//! `#closedEdits`, `liveReview`, and what a session has cost (`#cost`, `#split`).
//!
//! The results are JSON as main hands them to the work board (`AgentReviewResult`, `FamilyEdits`).

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime};

use futures_util::StreamExt;
use serde_json::value::RawValue;
use serde_json::{Map, Value, json};

use super::super::AgentControl;
use super::super::fail::{Fail, R};
use super::super::host::{Deadline, HostState};
use super::super::js::{one_line, trim};
use super::super::state::SessionState;
use super::super::text::{ask_title, current_step, is_agent_card, transcript_page, waits};
use super::super::types::{ClosedChild, ControlTab, CostSplit, StoredSession, TabStatus};
use super::super::util::{Flight, join};
use super::super::{Mem, Shared, Spend};
use crate::agentctl::rules::pickup::{WorkerResult, parse_worker_result};
use crate::git::branches::{ReviewFacts, ReviewParent, ReviewPass, WorktreeRef};
use crate::relock::Relock;

/// How many of an opener's children are read at once: each read runs several gits, and an opener's whole family was
/// read together on every push and every 10 s sweep (#786).
pub(super) const REVIEW_PARALLEL: usize = 4;
/// Recheck even without a stamp change. Edits in place below the top folder may move no stamp.
pub(super) const RECHECK: Duration = Duration::from_secs(60);
const MAX_CHILDREN: usize = 512;

type FileStamp = Option<(u64, SystemTime)>;

#[derive(Clone, PartialEq, Eq, Hash)]
struct ChildKey {
    tab: String,
    path: String,
    branch: String,
    base_cwd: String,
    run: Option<u64>,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct CheckoutStamp {
    own: Vec<FileStamp>,
    parent: ReviewParent,
}

pub(super) struct Stamp {
    key: ChildKey,
    files: CheckoutStamp,
}

impl Stamp {
    pub(super) async fn read(tab: &ControlTab) -> Option<Self> {
        if tab.device.is_some() {
            return None;
        }
        let tree = tab.worktree.as_ref()?.reference();
        let key = ChildKey {
            tab: tab.tab_id.clone(),
            path: tree.path.clone(),
            branch: tree.branch.clone(),
            base_cwd: tree.base_cwd.clone(),
            run: tab.last_run.as_ref().and_then(|run| run.id),
        };
        let files = tokio::task::spawn_blocking(move || checkout_stamp(&tree))
            .await
            .ok()??;
        Some(Self { key, files })
    }
}

/// Per ended turn, keep only a clean review or a reason to leave the checkout alone.
/// No cached answer can approve retirement.
pub(super) struct Children<T> {
    known: HashMap<ChildKey, (CheckoutStamp, Instant, T)>,
    order: VecDeque<ChildKey>,
}

impl<T: Clone> Children<T> {
    pub(super) fn new() -> Self {
        Self {
            known: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    pub(super) fn get(&mut self, stamp: &Stamp) -> Option<T> {
        let (seen, at, value) = self.known.get(&stamp.key)?;
        if *seen == stamp.files && at.elapsed() < RECHECK {
            return Some(value.clone());
        }
        self.known.remove(&stamp.key);
        self.order.retain(|key| key != &stamp.key);
        None
    }

    pub(super) fn keep(&mut self, stamp: Stamp, value: T) {
        if self
            .known
            .insert(stamp.key.clone(), (stamp.files, Instant::now(), value))
            .is_none()
        {
            self.order.push_back(stamp.key);
        }
        while self.order.len() > MAX_CHILDREN {
            if let Some(oldest) = self.order.pop_front() {
                self.known.remove(&oldest);
            }
        }
    }
}

static REVIEWED: LazyLock<Mutex<Children<ReviewFacts>>> =
    LazyLock::new(|| Mutex::new(Children::new()));

fn file_stamp(path: &Path) -> FileStamp {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()?))
}

/// A checkout's git folder: its `.git` folder, or the one its `.git` file names (a linked worktree's).
fn git_dir(checkout: &Path) -> Option<PathBuf> {
    let dot = checkout.join(".git");
    if std::fs::metadata(&dot).ok()?.is_dir() {
        return Some(dot);
    }
    let named = std::fs::read_to_string(&dot).ok()?;
    Some(checkout.join(named.trim().strip_prefix("gitdir:")?.trim()))
}

/// What a commit, checkout, reset, stage, merge, fetch or push in the child's worktree or its parent checkout moves,
/// read from the file system without git: the worktree's top folder (a file made or removed there), its git folder's
/// `HEAD`, `index` and `HEAD` log, the branch's ref and log, `packed-refs`, `FETCH_HEAD`, the remote ref folders, and the parent checkout's `HEAD`, `index` and `HEAD` log. None when either
/// is no git checkout this computer can read.
pub(super) fn checkout_stamp(worktree: &WorktreeRef) -> Option<CheckoutStamp> {
    let tree = Path::new(&worktree.path);
    let own = git_dir(tree)?;
    let parent = git_dir(Path::new(&worktree.base_cwd))?;
    let common = std::fs::read_to_string(own.join("commondir"))
        .map_or_else(|_| own.clone(), |shared| own.join(shared.trim()));
    let branch = common.join("refs").join("heads").join(&worktree.branch);
    let remotes = common.join("refs").join("remotes");
    // A sibling's ref and index must not split a shared parent read.
    let own = [
        tree.to_owned(),
        own.join("HEAD"),
        own.join("index"),
        own.join("logs").join("HEAD"),
        common
            .join("logs")
            .join("refs")
            .join("heads")
            .join(&worktree.branch),
        branch,
    ];
    let head = std::fs::read_to_string(parent.join("HEAD")).ok()?;
    let mut paths = vec![
        common.join("config"),
        common.join("refs/heads/dev"),
        common.join("refs/heads/main"),
        common.join("refs/tags"),
        common.join("packed-refs"),
        common.join("FETCH_HEAD"),
        parent.join("HEAD"),
        parent.join("index"),
        parent.join("logs").join("HEAD"),
        remotes.clone(),
    ];
    if let Some(name) = head.trim().strip_prefix("ref: refs/heads/") {
        paths.push(common.join("refs/heads").join(name));
    }
    let mut each_remote: Vec<PathBuf> = std::fs::read_dir(&remotes)
        .map(|entries| entries.flatten().map(|entry| entry.path()).collect())
        .unwrap_or_default();
    each_remote.sort();
    paths.extend(each_remote);
    Some(CheckoutStamp {
        own: own.iter().map(|path| file_stamp(path)).collect(),
        parent: ReviewParent {
            head,
            files: paths.iter().map(|path| file_stamp(path)).collect(),
        },
    })
}

/// A JavaScript number as JSON: a whole one is written without a fraction.
fn js_num(value: f64) -> Value {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        json!(value as i64)
    } else {
        json!(value)
    }
}

/// `epochMs`: a time as milliseconds, from an ISO string or a number; None when it is neither.
fn epoch_ms(value: Option<&Value>) -> Option<f64> {
    let ms = match value? {
        Value::String(text) => {
            crate::schedules::rules::date_parse(text, &crate::schedules::rules::Local)? as f64
        }
        Value::Number(number) => number.as_f64()?,
        _ => return None,
    };
    ms.is_finite().then_some(ms)
}

pub(super) fn saved_edits(messages: &RawValue, cwd: &str) -> serde_json::Result<Value> {
    crate::turn_edits::saved(messages, cwd, |time| {
        epoch_ms(Some(time)).map_or(Value::Null, js_num)
    })
}

/// `isTurnEdits`: a `get_turn_edits` answer (anything else, from an older host, says nothing).
fn is_turn_edits(data: &Value) -> bool {
    data.get("messages").is_some_and(Value::is_array)
}

/// `isGitUnlanded`: a `get_git_unlanded` answer that names files.
fn is_git_unlanded(data: &Value) -> bool {
    data.get("files").is_some_and(Value::is_array)
}

/// `costSplitOf`: `get_session_spend`'s providers folded into the two kinds (a free provider costs nothing).
pub(super) fn cost_split_of(providers: &Map<String, Value>) -> CostSplit {
    let mut split = CostSplit::default();
    for row in providers.values() {
        let Some(cost) = row
            .get("cost")
            .and_then(Value::as_f64)
            .filter(|cost| cost.is_finite() && *cost > 0.0)
        else {
            continue;
        };
        match row.get("billing").and_then(Value::as_str) {
            Some("metered") => split.charged += cost,
            Some("subscription") => split.estimate += cost,
            _ => {}
        }
    }
    split
}

impl Mem {
    /// The read of the closed turn `place`, and whether the caller is the one to do it. A read whose reader went away
    /// is started again.
    pub(in crate::agentctl::service) fn closed_turn(
        &mut self,
        place: &str,
    ) -> (Shared<Value>, bool) {
        if let Some(known) = self
            .closed_turns
            .get(place)
            .filter(|turn| !turn.abandoned())
        {
            return (known.clone(), false);
        }
        let turn: Shared<Value> = Flight::new();
        self.closed_turns.delete(place);
        self.closed_turns.set(place, turn.clone());
        self.trim_closed_turns();
        (turn, true)
    }

    /// The read `turn` settled: a failed one is asked again, unless a newer read took its place meanwhile.
    pub(in crate::agentctl::service) fn closed_turn_read(
        &mut self,
        place: &str,
        turn: &Shared<Value>,
        failed: bool,
    ) {
        if failed
            && self
                .closed_turns
                .get(place)
                .is_some_and(|known| known.same(turn))
        {
            self.closed_turns.delete(place);
        }
        self.trim_closed_turns();
    }

    /// A read under way stays: let go of, the next ask would read the same file beside it.
    fn trim_closed_turns(&mut self) {
        self.closed_turns
            .trim_only(super::super::CLOSED_TURNS_KEPT, |turn| !turn.pending());
    }
}

impl AgentControl {
    pub(super) async fn stored_edits(&self, row: &StoredSession, cwd: &str) -> R<Value> {
        let messages = self.host.stored_messages_raw(row).await?;
        saved_edits(&messages, cwd).map_err(|error| Fail::Other {
            message: format!("storedMessages: main answered {error}"),
            code: Some("port_answer".into()),
        })
    }

    fn review_attention(&self, state: &HostState, tab: &ControlTab, item: &mut Map<String, Value>) {
        item.extend(self.report_fields(state, tab));
        let card = tab.asks.iter().find(|entry| !is_agent_card(entry));
        if let Some(card) = card
            && tab.status.is_up()
            && !self.worker_revoked(tab)
        {
            let title = ask_title(&card.request);
            let question = trim(&title);
            item.insert("waiting".into(), json!(true));
            if !question.is_empty() {
                item.insert("question".into(), json!(one_line(question, 240)));
            }
        }
    }

    /// Git, transcript and cost reads may finish after a report or even after release.
    /// Recheck pending attention against the live family without starting another read.
    pub(crate) fn refresh_review_waits(&self, parent: &str, review: &mut Value) {
        let Some(items) = review.get_mut("items").and_then(Value::as_array_mut) else {
            return;
        };
        let state = self.host.state();
        items.retain_mut(|row| {
            if row["waiting"] != true {
                return true;
            }
            let Some(tab) = state
                .tabs
                .iter()
                .find(|tab| row["tabId"] == tab.tab_id && !tab.hidden)
            else {
                return false;
            };
            if state.parent_of(&tab.tab_id).is_some_and(|id| id != parent) {
                return false;
            }
            if let Some(item) = row.as_object_mut() {
                for key in ["waiting", "question", "report"] {
                    item.shift_remove(key);
                }
                self.review_attention(&state, tab, item);
            }
            true
        });
    }

    fn review_row(&self, tab: &ControlTab, running: bool) -> Map<String, Value> {
        let mut item = Map::new();
        item.insert("tabId".into(), json!(tab.tab_id));
        if let Some(device) = tab.device.as_deref().filter(|device| !device.is_empty()) {
            item.insert("device".into(), json!(device));
        }
        for key in ["commitsAhead", "files", "added", "removed", "uncommitted"] {
            item.insert(key.into(), json!(0));
        }
        if running && let Some(since) = tab.busy_since.filter(|since| *since != 0.0) {
            item.insert("runningSince".into(), js_num(since));
        }
        // A stop, close or delete of it is in flight (`momo_session_stop` waits up to `stop_wait_ms`).
        if self.mem().closing.contains(&tab.tab_id) {
            item.insert("stopping".into(), json!(true));
        }
        item
    }

    /// `#reviewItem`: a child's review item, or None when nothing is left to review: an idle child whose branch
    /// landed (its tip is in the parent's branch or the upstream it tracks) with no uncommitted or untracked file,
    /// which ended well and waits on no answer. A landed child with files left over lists only those files.
    async fn review_item(
        &self,
        tab: &ControlTab,
        session: &SessionState,
        pass: &ReviewPass,
    ) -> Option<Value> {
        // A tab restored but not started (asleep) runs nothing; one starting or restarting may still be working.
        let running = tab.busy
            || waits(tab)
            || !(tab.status.is_up() || tab.status == super::super::types::TabStatus::Asleep);
        let conflict = self.mem().conflicts.get(&tab.tab_id).cloned();
        let mut item = self.review_row(tab, running);
        if let Some(path) = tab.session_path.as_deref().filter(|path| !path.is_empty()) {
            item.insert("sessionPath".into(), json!(path));
        }
        item.insert("title".into(), json!(tab.name()));
        item.insert(
            "state".into(),
            json!(if running {
                "running"
            } else if conflict.is_some() {
                "conflict"
            } else {
                "needs-review"
            }),
        );
        item.insert(
            "answer".into(),
            json!(
                match session.last.as_deref().filter(|last| !last.is_empty()) {
                    Some(last) => one_line(last, 240),
                    None => String::new(),
                }
            ),
        );
        if running && let Some(step) = session.step.as_deref().filter(|step| !step.is_empty()) {
            item.insert("step".into(), json!(step));
        }
        let failed = !running
            && (matches!(
                tab.last_run.as_ref().map(|run| run.stop_reason.as_str()),
                Some("error" | "aborted")
            ) || matches!(
                parse_worker_result(session.last.as_deref()),
                Some(WorkerResult::Problem { .. })
            ));
        if failed {
            item.insert("failed".into(), json!(true));
        }
        if let Some(conflict) = &conflict {
            item.insert("note".into(), json!(conflict.join(", ")));
        }
        self.review_attention(&self.host.state(), tab, &mut item);
        let waiting = item.contains_key("waiting");
        let Some(worktree) = &tab.worktree else {
            return Some(Value::Object(item));
        };
        let reference = worktree.reference();
        let resting = !running && !failed && !waiting;
        let stamp = if !running {
            Stamp::read(tab).await
        } else {
            None
        };
        let cached = stamp
            .as_ref()
            .and_then(|stamp| REVIEWED.relock().get(stamp));
        let facts = match cached {
            Some(facts) => Ok(facts),
            None => {
                let read = self
                    .host
                    .review_facts(
                        pass,
                        stamp.as_ref().map(|s| &s.files.parent),
                        &reference,
                        tab.device.as_deref(),
                    )
                    .await;
                if let Ok(facts) = &read
                    && facts.uncommitted == 0
                    && let Some(stamp) = stamp
                {
                    REVIEWED.relock().keep(stamp, facts.clone());
                }
                read
            }
        };
        match facts {
            Ok(facts) => {
                if facts.merged && facts.uncommitted == 0 && resting {
                    self.mem().conflicts.remove(&tab.tab_id);
                    return None;
                }
                item.insert("branch".into(), json!(facts.branch));
                item.insert("baseBranch".into(), json!(facts.base_branch));
                item.insert("commitsAhead".into(), json!(facts.commits_ahead));
                item.insert("files".into(), json!(facts.files));
                item.insert("added".into(), json!(facts.added));
                item.insert("removed".into(), json!(facts.removed));
                item.insert("uncommitted".into(), json!(facts.uncommitted));
                Some(Value::Object(item))
            }
            Err(_) => {
                item.insert("branch".into(), json!(worktree.branch));
                Some(Value::Object(item))
            }
        }
    }

    /// `reviewItems`: the sessions `caller_tab_id` opened that wait for the person (or still run), for the work
    /// board.
    pub async fn review_items(&self, caller_tab_id: &str) -> R<Value> {
        Ok(self
            .review(caller_tab_id)
            .await?
            .get("items")
            .cloned()
            .unwrap_or_else(|| json!([])))
    }

    fn cached_usage(&self, tab: &ControlTab) -> Value {
        let mem = self.mem();
        let spend = mem.last_spend.get(&tab.tab_id);
        let mut usage = json!({"cost":js_num(spend.map_or(0.0, |s| s.cost))});
        if let Some(split) = spend.and_then(|s| s.split) {
            usage["split"] = json!(split);
        }
        usage
    }

    /// What a session runs on and has cost so far (`usageOf`): its model, whole-journal cost and the cost's split.
    async fn usage_of(&self, tab: &ControlTab, session: Option<SessionState>) -> Value {
        let (state, cost, split) = tokio::join!(
            async {
                match session {
                    Some(session) => session,
                    None => self.session_state(tab).await,
                }
            },
            self.cost(tab),
            self.split(tab),
        );
        let mut usage = Map::new();
        if let Some(model) = state.state.as_ref().and_then(|state| state.model.as_ref()) {
            usage.insert(
                "model".into(),
                json!(format!("{}/{}", model.provider, model.id)),
            );
        }
        usage.insert("cost".into(), js_num(cost));
        if let Some(split) = split {
            usage.insert("split".into(), json!(split));
        }
        Value::Object(usage)
    }

    /// `review`: the work board's list (`review_items`) plus what every session `caller_tab_id` opened runs on and
    /// has cost, the landed ones without an item included: the family's cost counts them all.
    pub async fn review(&self, caller_tab_id: &str) -> R<Value> {
        let Some(mut tabs) = self.host.state().tabs(caller_tab_id) else {
            return Ok(json!({ "items": [], "usage": {} }));
        };
        let own: HashSet<_> = self
            .opened_by(&self.host.state(), caller_tab_id, &tabs)
            .into_iter()
            .collect();
        // An unrelated untitled tab must not start a stored-session listing for this board.
        tabs.retain(|tab| {
            tab.tab_id == caller_tab_id || (!tab.hidden && own.contains(&tab.tab_id))
        });
        self.name_untitled(&mut tabs).await;
        let children = tabs.iter().filter(|tab| tab.tab_id != caller_tab_id);
        // The session's own journal too: the family's cost (Work tree head) is it plus all it opened.
        let caller = tabs.iter().find(|tab| tab.tab_id == caller_tab_id);
        let pass = &ReviewPass::default();
        let rows: Vec<_> = children
            .map(|tab| {
                join::boxed(async move {
                    let session = self.session_snapshot(tab).await;
                    let reviewed = self.mem().reviewed.contains_key(&tab.tab_id);
                    let Some(session) = session else {
                        // No title, transcript, questions or checkout facts until the owner confirms.
                        let item = (!reviewed).then(|| {
                            let mut item = self.review_row(tab, true);
                            let line = self
                                .host
                                .state()
                                .down_link(tab)
                                .map(|link| link.down_line())
                                .unwrap_or_else(|| "visibility not confirmed".to_owned());
                            item.insert("title".into(), json!(tab.tab_id));
                            item.insert("state".into(), json!("running"));
                            item.insert("step".into(), json!(line));
                            item.insert("answer".into(), json!(""));
                            Value::Object(item)
                        });
                        return (item, self.cached_usage(tab), tab.tab_id.clone());
                    };
                    let (item, usage) = tokio::join!(
                        async {
                            if reviewed {
                                None
                            } else {
                                self.review_item(tab, &session, pass).await
                            }
                        },
                        self.usage_of(tab, Some(session.clone())),
                    );
                    (
                        item,
                        usage,
                        tab.session_path
                            .clone()
                            .unwrap_or_else(|| tab.tab_id.clone()),
                    )
                })
            })
            .collect();
        // A few children at a time, in their order, on this task (a recorded call's scope stays visible to each).
        let rows = futures_util::stream::iter(rows)
            .buffered(REVIEW_PARALLEL)
            .collect::<Vec<_>>();
        let caller_usage = async {
            match caller {
                Some(caller) if self.host.state().down_link(caller).is_some() => {
                    Some(self.cached_usage(caller))
                }
                Some(caller) => {
                    let mut shown = caller.clone();
                    shown.hidden = false;
                    Some(self.usage_of(&shown, None).await)
                }
                None => None,
            }
        };
        let (rows, caller_usage) = tokio::join!(rows, caller_usage);
        let mut usage = Map::new();
        for (_, row_usage, key) in &rows {
            usage.insert(key.clone(), row_usage.clone());
        }
        if let (Some(caller), Some(caller_usage)) = (caller, caller_usage) {
            usage.insert(
                caller
                    .session_path
                    .clone()
                    .unwrap_or_else(|| caller_tab_id.to_owned()),
                caller_usage,
            );
        }
        let items: Vec<Value> = rows.into_iter().filter_map(|(item, _, _)| item).collect();
        let delegation = delegation(&self.host.state(), caller_tab_id);
        let mut review = json!({ "items": items, "usage": usage, "delegation": delegation });
        self.refresh_review_waits(caller_tab_id, &mut review);
        Ok(review)
    }

    /// `familyEdits`: what each session `caller_tab_id` opened changed, for its work board's "Changed" row: its
    /// newest turn's edit calls (`get_turn_edits` of its own omp, or its saved file while it is not started) and, in
    /// a worktree, what its branch has not landed (`get_git_unlanded`); with `since`, also each one closed after its
    /// work landed since then (its saved file, read once). Asked through main, so a window viewing the opener (a
    /// phone) counts children it holds no tab of. A session hidden from agents is left out.
    pub async fn family_edits(&self, caller_tab_id: &str, since: Option<f64>) -> R<Value> {
        let Some(tabs) = self.host.state().tabs(caller_tab_id) else {
            return Ok(json!({ "members": [] }));
        };
        let own = self.opened_by(&self.host.state(), caller_tab_id, &tabs);
        let ask = |tab: &ControlTab, kind: &'static str, valid: fn(&Value) -> bool| {
            let tab_id = tab.tab_id.clone();
            async move {
                self.host
                    .command(
                        &tab_id,
                        &json!({ "type": kind }),
                        Deadline::Ms(self.tuning.state_timeout_ms),
                    )
                    .await
                    .ok()
                    .filter(|response| response.success)
                    .and_then(|response| response.data)
                    .filter(valid)
            }
        };
        let open = join::all(
            tabs.iter()
                .filter(|tab| own.contains(&tab.tab_id) && !tab.hidden)
                .map(|tab| {
                    let ask = &ask;
                    join::boxed(async move {
                        let ready = tab.status.is_up();
                        let saved = tab
                            .session_path
                            .as_deref()
                            .map(|path| self.tab_row(tab, path));
                        let (edits, unlanded) = tokio::join!(
                            async {
                                if ready {
                                    ask(tab, "get_turn_edits", is_turn_edits).await
                                } else if let Some(saved) = &saved {
                                    self.stored_edits(saved, &tab.cwd).await.ok()
                                } else {
                                    None
                                }
                            },
                            async {
                                if tab.worktree.is_some() && ready {
                                    ask(tab, "get_git_unlanded", is_git_unlanded).await
                                } else {
                                    None
                                }
                            },
                        );
                        let mut member = Map::new();
                        member.insert(
                            "key".into(),
                            json!(
                                tab.session_path
                                    .clone()
                                    .unwrap_or_else(|| tab.tab_id.clone())
                            ),
                        );
                        member.insert("title".into(), json!(tab.name()));
                        member.insert("live".into(), json!(tab.busy || waits(tab)));
                        if let Some(device) =
                            tab.device.as_deref().filter(|device| !device.is_empty())
                        {
                            member.insert("device".into(), json!(device));
                        }
                        member.insert("edits".into(), edits.unwrap_or(Value::Null));
                        member.insert("unlanded".into(), unlanded.unwrap_or(Value::Null));
                        Value::Object(member)
                    })
                })
                .collect(),
        )
        .await;
        let caller = tabs.iter().find(|tab| tab.tab_id == caller_tab_id);
        let shown: HashSet<String> = tabs
            .iter()
            .map(|tab| {
                format!(
                    "{}\0{}",
                    tab.device.as_deref().unwrap_or(""),
                    tab.session_path.as_deref().unwrap_or("")
                )
            })
            .collect();
        let closed: Vec<ClosedChild> = match (since, caller.and_then(|c| c.session_path.as_deref()))
        {
            (Some(since), Some(path)) if !path.is_empty() => self
                .host
                .state()
                .closed_children
                .iter()
                .filter(|child| {
                    child.opened_by_session == path
                        && child.opened_by_device.as_deref().unwrap_or_default()
                            == caller.and_then(|c| c.device.as_deref()).unwrap_or_default()
                        && child.closed_at >= since
                        && !shown.contains(&format!(
                            "{}\0{}",
                            child.device.as_deref().unwrap_or(""),
                            child.path
                        ))
                })
                .cloned()
                .collect(),
            _ => Vec::new(),
        };
        let closed_members = join::all(
            closed
                .iter()
                .map(|child| join::boxed(self.closed_edits(child)))
                .collect(),
        )
        .await;
        let mut members = open;
        members.extend(closed_members);
        Ok(json!({ "members": members }))
    }

    /// `#closedEdits`: a closed child's last turn never changes: its saved file is read once, on the computer it ran
    /// on (a paired device's through its stock helper); a failed read is tried again on the next ask.
    async fn closed_edits(&self, child: &ClosedChild) -> Value {
        // Reopened and closed again, the same file holds a newer last turn: each close is its own version.
        let place = format!(
            "{}\0{}\0{}",
            child.device.as_deref().unwrap_or(""),
            child.path,
            super::super::js::number(child.closed_at)
        );
        let (turn, owner) = self.mem().closed_turn(&place);
        if owner {
            let guard = turn.guard();
            let row = StoredSession {
                id: child.path.clone(),
                path: child.path.clone(),
                title: child.title.clone(),
                cwd: child.cwd.clone(),
                device: child.device.clone(),
                ..StoredSession::default()
            };
            let read = self.stored_edits(&row, &child.cwd).await;
            let failed = read.is_err();
            turn.settle(read);
            drop(guard);
            self.mem().closed_turn_read(&place, &turn, failed);
        }
        let edits = match turn.wait().await {
            Some(Ok(edits)) => edits,
            _ => Value::Null,
        };
        let mut member = Map::new();
        member.insert("key".into(), json!(child.path));
        member.insert("title".into(), json!(child.title));
        member.insert("live".into(), json!(false));
        if let Some(device) = child.device.as_deref().filter(|device| !device.is_empty()) {
            member.insert("device".into(), json!(device));
        }
        member.insert("edits".into(), edits);
        member.insert("unlanded".into(), Value::Null);
        Value::Object(member)
    }

    /// `liveReview`: `last` (the review list last sent) with what moves inside a running child's turn read again:
    /// its step and what it has cost so far. Only the running children (of `only`, when given: those that moved on
    /// since) are read, with no git. None when none of `caller_tab_id`'s children it would read runs.
    pub async fn live_review(
        &self,
        caller_tab_id: &str,
        last: Value,
        only: Option<Vec<String>>,
    ) -> R<Option<Value>> {
        let Some(tabs) = self.host.state().tabs(caller_tab_id) else {
            return Ok(None);
        };
        let own = self.opened_by(&self.host.state(), caller_tab_id, &tabs);
        let running: Vec<&ControlTab> = tabs
            .iter()
            .filter(|tab| {
                own.contains(&tab.tab_id)
                    && !tab.hidden
                    && tab.busy
                    && only.as_ref().is_none_or(|only| only.contains(&tab.tab_id))
            })
            .collect();
        if running.is_empty() {
            return Ok(None);
        }
        let mut usage: Map<String, Value> = last
            .get("usage")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let mut items: Vec<Value> = last
            .get("items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let reads = join::all(
            running
                .iter()
                .map(|tab| {
                    join::boxed(async move {
                        tokio::join!(
                            async {
                                self.host
                                    .command(
                                        &tab.tab_id,
                                        &json!({ "type": "get_transcript_page", "fromEnd": true, "limit": 8 }),
                                        Deadline::Ms(self.tuning.state_timeout_ms),
                                    )
                                    .await
                                    .ok()
                                    .filter(|response| response.success)
                                    .and_then(|response| response.data)
                                    .and_then(|data| transcript_page(&data))
                            },
                            self.cost(tab),
                            self.split(tab),
                        )
                    })
                })
                .collect(),
        )
        .await;
        for (tab, (page, cost, split)) in running.iter().zip(reads) {
            let key = tab
                .session_path
                .clone()
                .unwrap_or_else(|| tab.tab_id.clone());
            let mut kept = usage
                .get(&key)
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_else(|| {
                    let mut fresh = Map::new();
                    fresh.insert("cost".into(), json!(0));
                    fresh
                });
            kept.shift_remove("split");
            kept.insert("cost".into(), js_num(cost));
            if let Some(split) = split {
                kept.insert("split".into(), json!(split));
            }
            usage.insert(key, Value::Object(kept));
            let Some(index) = items
                .iter()
                .position(|item| item.get("tabId").and_then(Value::as_str) == Some(&tab.tab_id))
            else {
                continue;
            };
            let Some(page) = page else { continue };
            if items[index].get("state").and_then(Value::as_str) != Some("running") {
                continue;
            }
            let Some(item) = items[index].as_object_mut() else {
                continue;
            };
            item.shift_remove("step");
            if let Some(step) = current_step(&page.messages).filter(|step| !step.is_empty()) {
                item.insert("step".into(), json!(step));
            }
        }
        let mut review = json!({ "items": items, "usage": usage });
        self.refresh_review_waits(caller_tab_id, &mut review);
        Ok(Some(review))
    }

    /// `#cost`: what a session has cost over its whole journal (the title bar's figure). While its omp cannot say
    /// (restarting, a paired device's link down, a read past its timeout) the last figure read stands: a cost never
    /// drops to nothing.
    pub async fn cost(&self, tab: &ControlTab) -> f64 {
        if tab.hidden {
            return 0.0;
        }
        let response = if tab.status.is_up() {
            self.host
                .command(
                    &tab.tab_id,
                    &json!({ "type": "get_session_stats" }),
                    Deadline::Ms(self.tuning.state_timeout_ms),
                )
                .await
                .ok()
        } else {
            None
        };
        let Some(response) = response.filter(|response| response.success) else {
            return self
                .mem()
                .last_spend
                .get(&tab.tab_id)
                .map_or(0.0, |spend| spend.cost);
        };
        let stats = response.data;
        let history = stats
            .as_ref()
            .and_then(|stats| stats.get("history"))
            .and_then(|history| history.get("cost"))
            .filter(|cost| cost.is_number());
        let read = history
            .or_else(|| stats.as_ref().and_then(|stats| stats.get("cost")))
            .and_then(Value::as_f64);
        let cost = read
            .filter(|read| read.is_finite() && *read > 0.0)
            .unwrap_or(0.0);
        let mut mem = self.mem();
        let split = mem
            .last_spend
            .get(&tab.tab_id)
            .and_then(|spend| spend.split);
        mem.last_spend
            .insert(tab.tab_id.clone(), Spend { cost, split });
        cost
    }

    /// `#split`: the session's spend split into a metered charge and a subscription's estimate, classed by its own
    /// host (`get_session_spend`: its journal per provider, that computer's auth data); the last split read while
    /// its omp cannot say.
    pub async fn split(&self, tab: &ControlTab) -> Option<CostSplit> {
        if tab.hidden {
            return None;
        }
        let response = if tab.status.is_up() {
            self.host
                .command(
                    &tab.tab_id,
                    &json!({ "type": "get_session_spend" }),
                    Deadline::Ms(self.tuning.state_timeout_ms),
                )
                .await
                .ok()
        } else {
            None
        };
        let providers = response
            .filter(|response| response.success)
            .and_then(|response| response.data)
            .and_then(|data| data.get("providers").and_then(Value::as_object).cloned());
        let Some(providers) = providers else {
            return self
                .mem()
                .last_spend
                .get(&tab.tab_id)
                .and_then(|spend| spend.split);
        };
        let split = cost_split_of(&providers);
        let mut mem = self.mem();
        let cost = mem
            .last_spend
            .get(&tab.tab_id)
            .map_or(0.0, |spend| spend.cost);
        mem.last_spend.insert(
            tab.tab_id.clone(),
            Spend {
                cost,
                split: Some(split),
            },
        );
        Some(split)
    }
}

/// How deep `tab_id` sits in the sessions that opened one another (its root, opened by nobody, is 0; the sessions it
/// opened are 1; Orca's `ROOT_DISPATCH_DEPTH` and worker depth), the deepest depth below it, and how many sessions
/// below it are live now. Shown on its work board only: nothing is limited by it (the owner's choice: agent work is
/// never capped). After Orca's `src/shared/orchestration/workers/nested-worker-depth.ts`, the computation only.
pub fn delegation(state: &super::super::host::HostState, tab_id: &str) -> Value {
    use std::collections::{HashMap, HashSet};
    let mut seen: HashSet<&str> = HashSet::from([tab_id]);
    let mut depth = 0u32;
    let mut at = tab_id;
    while let Some(parent) = state.parent_of(at) {
        if !seen.insert(parent) {
            break;
        }
        depth += 1;
        at = parent;
    }
    let mut children: HashMap<&str, Vec<&str>> = HashMap::new();
    for (child, parent) in &state.parents {
        children
            .entry(parent.caller_tab_id.as_str())
            .or_default()
            .push(child.as_str());
    }
    let live = |id: &str| {
        state
            .tabs
            .iter()
            .any(|tab| tab.tab_id == id && !matches!(tab.status, TabStatus::Exited))
    };
    let mut deepest = depth;
    let mut count = 0u32;
    let mut below: HashSet<&str> = HashSet::from([tab_id]);
    let mut queue = vec![(tab_id, depth)];
    while let Some((id, level)) = queue.pop() {
        for &child in children.get(id).map(Vec::as_slice).unwrap_or_default() {
            if !below.insert(child) {
                continue;
            }
            if live(child) {
                count += 1;
                deepest = deepest.max(level + 1);
            }
            queue.push((child, level + 1));
        }
    }
    json!({ "depth": depth, "deepest": deepest, "live": count })
}

#[cfg(test)]
mod tests {
    //! An opener's children are read a few at a time, and a landed, clean child is not read by git again while its
    //! worktree, its branch, its parent checkout and its turns stay as they were (#786).

    use std::path::Path;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use serde_json::{Map, Value, json};

    use super::super::super::host::Caps;
    use super::super::super::tests::{play_main, port_for};
    use super::super::super::tuning::Tuning;
    use super::super::super::{AgentControl, Files};
    use super::REVIEW_PARALLEL;
    use crate::agentctl::journal::system_clock;
    use crate::git::sh;

    const OK: &str = r#"{"type":"response","success":true,"data":{}}"#;

    fn facts(merged: bool, uncommitted: u32) -> Value {
        json!({ "branch": "omp/agent/a", "baseBranch": "main", "commitsAhead": 0, "files": [],
                "uncommitted": uncommitted, "untracked": 0, "merged": merged })
    }

    fn child(id: &str, worktree: &Value, run: u64, busy: bool) -> Value {
        json!({ "tabId": id, "title": id, "cwd": worktree["path"], "status": "ready", "busy": busy, "asks": [],
                "hidden": false, "sessionPath": format!("/s/{id}.jsonl"), "worktree": worktree,
                "lastRun": { "id": run, "stopReason": "stop" } })
    }

    /// `boss` and the children it opened.
    fn family(children: Vec<Value>) -> Value {
        let boss = json!({ "tabId": "boss", "title": "boss", "cwd": "/w", "status": "ready", "busy": false,
                           "asks": [], "hidden": false, "sessionPath": "/s/boss.jsonl" });
        let mut windows = Map::from_iter([("boss".to_owned(), json!("w"))]);
        let mut parents = Map::new();
        let mut tabs = vec![boss];
        for kid in children {
            let id = kid["tabId"].as_str().unwrap().to_owned();
            windows.insert(id.clone(), json!("w"));
            parents.insert(id, json!({ "callerTabId": "boss" }));
            tabs.push(kid);
        }
        json!({ "enabled": true, "tabs": tabs, "windowOf": windows, "parents": parents })
    }

    fn commit(dir: &Path, file: &str) {
        std::fs::write(dir.join(file), file).unwrap();
        sh(dir, &["add", file]);
        sh(dir, &["commit", "-qm", file]);
    }

    fn control_of(
        port: Arc<crate::ports::Port<super::super::super::host::HostState>>,
    ) -> AgentControl {
        AgentControl::new(
            port,
            Caps::default(),
            &Files::default(),
            Tuning::default(),
            system_clock(),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn a_parent_switch_mid_review_cannot_hide_a_child_under_the_new_head() {
        use super::super::super::host::Services;
        use super::{ReviewPass, SessionState};

        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("main");
        crate::git::repo_at(&main);
        commit(&main, "only-on-first-base");
        let mut kids = Vec::new();
        for name in ["early", "late"] {
            let tree = dir.path().join(name);
            sh(
                &main,
                &["worktree", "add", "-qb", name, tree.to_str().unwrap()],
            );
            let worktree = json!({"name":name,"branch":name,"baseCwd":main,"path":tree});
            kids.push(child(name, &worktree, 1, false));
        }
        let (port, _lines) = port_for(family(kids));
        let control = AgentControl::new(
            port,
            Caps {
                services: Services::Desktop,
                ..Caps::default()
            },
            &Files::default(),
            Tuning::default(),
            system_clock(),
        )
        .unwrap();
        let state = control.host.state();
        let pass = ReviewPass::default();
        let session = SessionState::default();
        assert!(
            control
                .review_item(&state.tabs[1], &session, &pass)
                .await
                .is_none()
        );

        // The later group sees a parent that no longer contains the workers' tip.
        sh(&main, &["checkout", "-qb", "before", "HEAD~1"]);
        let late = control.review_item(&state.tabs[2], &session, &pass).await;
        let next = control
            .review_item(&state.tabs[2], &session, &ReviewPass::default())
            .await;
        for row in [next, late] {
            let row = row.expect("a verdict from the first base hid the unmerged worker");
            assert_eq!(row["baseBranch"], "before");
            assert_eq!(row["commitsAhead"], 1);
        }

        // Moving the same branch also changes the base, even with an identical HEAD file.
        sh(&main, &["merge", "-q", "--ff-only", "late"]);
        assert!(
            control
                .review_item(&state.tabs[2], &session, &pass)
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn a_landed_clean_child_is_read_by_git_again_only_once_something_moved() {
        let dir = std::env::temp_dir().join(format!("momo-review-landed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let main = dir.join("main");
        std::fs::create_dir_all(&main).unwrap();
        sh(&main, &["init", "-q", "-b", "main"]);
        commit(&main, "one");
        let tree = dir.join("a");
        sh(
            &main,
            &[
                "worktree",
                "add",
                "-q",
                &tree.to_string_lossy(),
                "-b",
                "omp/agent/a",
            ],
        );
        let worktree = json!({ "name": "omp/agent/a", "branch": "omp/agent/a",
                               "baseCwd": main.to_string_lossy(), "path": tree.to_string_lossy() });
        let dirty = Arc::new(AtomicBool::new(false));
        let (port, lines) = port_for(family(vec![child("kid", &worktree, 1, false)]));
        let answers = dirty.clone();
        let asked = play_main(port.clone(), lines, move |method, _| match method {
            "command" => Ok(serde_json::from_str(OK).unwrap()),
            "branchFacts" => Ok(if answers.load(Ordering::SeqCst) {
                facts(true, 1)
            } else {
                facts(true, 0)
            }),
            other => Err(format!("no {other}")),
        });
        let control = control_of(port.clone());
        let reads = || {
            asked
                .lock()
                .unwrap()
                .iter()
                .filter(|(method, _)| method == "branchFacts")
                .count()
        };
        let items = || async {
            control.review("boss").await.unwrap()["items"]
                .as_array()
                .unwrap()
                .len()
        };
        let show = |version: u64, kid: Value| {
            crate::ports::apply_state(&port, version, &family(vec![kid]).to_string()).unwrap();
        };

        assert_eq!(
            (items().await, reads()),
            (0, 1),
            "landed and clean: no item"
        );
        assert_eq!(
            (items().await, reads()),
            (0, 1),
            "nothing moved: git is not asked"
        );

        commit(&tree, "work");
        assert_eq!((items().await, reads()), (0, 2), "a commit in the worktree");
        assert_eq!((items().await, reads()), (0, 2));

        std::fs::write(tree.join("new.txt"), "new").unwrap();
        assert_eq!(
            (items().await, reads()),
            (0, 3),
            "a file made in the worktree"
        );
        assert_eq!((items().await, reads()), (0, 3));

        commit(&main, "two");
        assert_eq!(
            (items().await, reads()),
            (0, 4),
            "the parent checkout moved"
        );

        show(2, child("kid", &worktree, 2, false));
        assert_eq!(
            (items().await, reads()),
            (0, 5),
            "the child ended another turn"
        );
        assert_eq!((items().await, reads()), (0, 5));

        // Work left over is listed, and read every time.
        dirty.store(true, Ordering::SeqCst);
        show(3, child("kid", &worktree, 3, false));
        assert_eq!((items().await, reads()), (1, 6));
        assert_eq!((items().await, reads()), (1, 7));

        // A running child is read every time.
        dirty.store(false, Ordering::SeqCst);
        show(4, child("kid", &worktree, 3, true));
        assert_eq!((items().await, reads()), (1, 8));
        assert_eq!((items().await, reads()), (1, 9));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn idle_unmerged_workers_do_not_repeat_git_on_every_sweep() {
        let temp = tempfile::tempdir().unwrap();
        let main = temp.path().join("main");
        crate::git::repo_at(&main);
        let mut kids = Vec::new();
        for n in 0..20 {
            let branch = format!("momo/agent/{n}");
            let tree = temp.path().join(format!("worker-{n}"));
            sh(
                &main,
                &["worktree", "add", "-qb", &branch, tree.to_str().unwrap()],
            );
            let mut kid = child(
                &format!("kid{n}"),
                &json!({
                    "name": branch, "branch": branch, "baseCwd": main, "path": tree,
                }),
                1,
                false,
            );
            kid["status"] = json!("asleep");
            kid["autoClosable"] = json!(true);
            kid["restored"] = json!(true);
            kid["lastRun"] = Value::Null;
            kids.push(kid);
        }
        // Git may pack every loose ref on the first commit after creating many branches.
        // Do that before measuring a change confined to just one child.
        sh(&main, &["pack-refs", "--all"]);
        let (port, lines) = port_for(family(kids));
        let asked = play_main(port.clone(), lines, |method, _| match method {
            "command" => Ok(serde_json::from_str(OK).unwrap()),
            "storedMessages" => {
                Ok(json!([{"role":"assistant","content":"Ready.\nResult: ok","stopReason":"stop"}]))
            }
            "branchFacts" => Ok(facts(false, 0)),
            "landing" => Ok(json!({"hasWork":true, "landed":false, "clean":true})),
            other => Err(format!("no {other}")),
        });
        let control = control_of(port);
        let reads = || {
            asked
                .lock()
                .unwrap()
                .iter()
                .filter(|(method, _)| matches!(method.as_str(), "branchFacts" | "landing"))
                .count()
        };
        let sweep = || async {
            let review = control.review("boss").await.unwrap();
            assert_eq!(review["items"].as_array().unwrap().len(), 20);
            control.auto_close("boss").await.unwrap();
        };
        sweep().await;
        let cold = reads();
        assert_eq!(
            cold, 40,
            "each worker has both a review and a retirement check"
        );
        for _ in 0..4 {
            sweep().await;
        }
        assert_eq!(reads(), cold, "no repeated git on unchanged workers");
        commit(&temp.path().join("worker-1"), "edited");
        sweep().await;
        assert_eq!(reads() - cold, 2, "only the moved child");
        let before = reads();
        commit(&main, "landed");
        sweep().await;
        assert_eq!(reads() - before, 40, "the base moved outside Momo");
    }

    #[tokio::test]
    async fn an_opener_s_children_are_read_a_few_at_a_time() {
        let kids: Vec<Value> = (0..REVIEW_PARALLEL + 2)
            .map(|n| {
                let worktree = json!({ "name": format!("omp/agent/{n}"), "branch": format!("omp/agent/{n}"),
                                       "baseCwd": "/repo", "path": format!("/wt/{n}") });
                child(&format!("kid{n}"), &worktree, 1, false)
            })
            .collect();
        let (port, mut lines) = port_for(family(kids));
        // Plays main: every branch read is kept unanswered until the test answers it.
        let kept: Arc<Mutex<Vec<u64>>> = Arc::default();
        let asked = Arc::new(AtomicUsize::new(0));
        let (keep, count, answers) = (kept.clone(), asked.clone(), port.clone());
        tokio::spawn(async move {
            while let Ok(Some(line)) = lines.next_line().await {
                let event: Value = serde_json::from_str(&line).unwrap();
                let data = &event["data"];
                let Some(ask) = data["ask"].as_u64() else {
                    continue;
                };
                match data["method"].as_str().unwrap_or("") {
                    "branchFacts" => {
                        count.fetch_add(1, Ordering::SeqCst);
                        keep.lock().unwrap().push(ask);
                    }
                    "command" => crate::ports::apply_answer(&answers, ask, Ok(OK)),
                    other => {
                        let refusal = format!("no {other}");
                        crate::ports::apply_answer(&answers, ask, Err((&refusal, None)));
                    }
                }
            }
        });
        let control = control_of(port.clone());
        let reading = tokio::spawn({
            let control = control.clone();
            async move { control.review("boss").await }
        });
        for _ in 0..400 {
            if asked.load(Ordering::SeqCst) >= REVIEW_PARALLEL {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(asked.load(Ordering::SeqCst), REVIEW_PARALLEL);

        // Answered as they come, every child is read.
        let unlanded = facts(false, 1).to_string();
        while !reading.is_finished() {
            for ask in kept.lock().unwrap().drain(..) {
                crate::ports::apply_answer(&port, ask, Ok(&unlanded));
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let review = reading.await.unwrap().ok().unwrap();
        assert_eq!(
            review["items"].as_array().unwrap().len(),
            REVIEW_PARALLEL + 2
        );
        assert_eq!(asked.load(Ordering::SeqCst), REVIEW_PARALLEL + 2);
    }
}
