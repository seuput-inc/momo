//! A tab goes on in another session (`switch_session`, `new_session`, `branch`, `fork`, `handoff`) in one claim: from
//! before its omp is asked until the omp said which session it is in, both sessions belong to the tab. A delete finds
//! either one busy, another tab finds either one held, and a delivery chosen for the session the tab leaves waits and
//! is then refused (`Ctx::expect_session`).
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::watch;

use crate::agent::journal::is_pending_native_id;
use crate::agentctl::service::host::canonical_local_path_key;
use crate::pool::state::{Ctx, Entry, Owner, Pool, R, owner_key};
use crate::pool::windows::AcquireRefusal;
use crate::server::{Fault, Scope};
use crate::sessions::deleted::Opening;
use crate::sidecar::{LocalCommand, LocalLane};

/// How long a delivery waits for a change under way before its sender is told to try again.
const SETTLE_WAIT: Duration = Duration::from_secs(20);
/// One read of the session an omp is in. Stock answers it after the commands before it, the change included.
const STATE_WAIT: Duration = Duration::from_secs(30);

/// The change under way on a tab (`Entry::session_change`).
pub(in crate::pool) struct SessionChange {
    token: u64,
    /// The session it goes to, when the command names one: held by this tab from the claim on.
    pub target: Option<String>,
    /// Dropped at the end, which wakes whoever waits for it.
    done: watch::Sender<()>,
}

/// The page commands that leave the tab in another session.
pub(in crate::pool) fn changes_session(kind: &str) -> bool {
    matches!(
        kind,
        "new_session" | "switch_session" | "branch" | "fork" | "handoff"
    )
}

pub(in crate::pool) fn session_changed() -> Fault {
    Fault::new(
        "session_changed",
        "The tab went on in another session, so nothing was sent to it.",
    )
}

pub(in crate::pool) fn target_changed() -> Fault {
    Fault::new(
        "target_changed",
        "The tab went on in another session, so nothing was done to it.",
    )
}

impl Entry {
    /// Whether the tab holds the session of `generation` and is not on its way to another one.
    pub(in crate::pool) fn in_session(&self, generation: u64) -> bool {
        self.session_generation == generation && self.session_change.is_none()
    }

    /// Ends what runs for the session the tab holds (`Entry::session_scope`).
    fn end_session_scope(&mut self) {
        std::mem::replace(&mut self.session_scope, Scope::detached()).cancel();
    }
}

fn changing() -> Fault {
    Fault::new(
        "busy",
        "The tab is going on in another session. Try again shortly.",
    )
}

fn same_file(entry: &Entry, path: &str) -> bool {
    let Some(file) = entry.session_file.as_deref() else {
        return false;
    };
    file == path
        // The conversation a pending id named, under the id its CLI gave it since.
        || is_pending_native_id(path) && entry.provisional_file.as_deref() == Some(path)
        || entry.device.is_none()
            && canonical_local_path_key(file) == canonical_local_path_key(path)
}

/// Whether the tab still holds the session an operation chose (`SessionPin` in agent control). The generation tells
/// apart what a path cannot: a tab with no file yet, and a chat an account switch moved to another file.
fn holds(entry: &Entry, expected: &Value) -> bool {
    let device = |device: Option<&str>| device.unwrap_or_default().to_owned();
    if device(entry.device.as_deref()) != device(expected["device"].as_str()) {
        return false;
    }
    let path = expected["sessionPath"].as_str().filter(|p| !p.is_empty());
    match (expected["generation"].as_u64(), path) {
        (Some(generation), _) if generation != entry.session_generation => false,
        // The tab let go of its file and nothing says yet which one it goes on in.
        (Some(_), Some(_)) => entry.session_file.is_some() || entry.moving_runtime(),
        (Some(_), None) => true,
        (None, Some(path)) => same_file(entry, path),
        (None, None) => entry.session_file.is_none(),
    }
}

impl Pool {
    /// The tab went on in another conversation: whatever was chosen for the one before is refused from here on.
    pub(super) fn leave_session(&mut self, seq: u64) {
        let generation = self.next_seq();
        if let Some(entry) = self.by_seq_mut(seq) {
            entry.session_generation = generation;
            entry.end_session_scope();
            // The next file only names the conversation it is in from here on.
            entry.left_session = None;
        }
    }
}

impl Ctx {
    /// Waits until no session change of the tab is under way.
    pub(in crate::pool) async fn session_settled(&self, tab: &str) -> R<()> {
        let deadline = tokio::time::Instant::now() + SETTLE_WAIT;
        while let Some(mut done) = self.with(|pool| {
            let change = pool.entry(tab)?.session_change.as_ref()?;
            Some(change.done.subscribe())
        }) {
            if tokio::time::timeout_at(deadline, done.changed())
                .await
                .is_err()
            {
                return Err(changing());
            }
        }
        Ok(())
    }

    /// The generation of the session `tab` holds when it is the one `expected` names; nothing to check without
    /// `expected`. What follows on the pool's thread with no await in between still finds that session.
    pub(in crate::pool) async fn expect_session(
        &self,
        tab: &str,
        expected: &Value,
    ) -> R<Option<u64>> {
        if !expected.is_object() {
            return Ok(None);
        }
        self.session_settled(tab).await?;
        self.with(|pool| {
            pool.entry(tab)
                .filter(|entry| holds(entry, expected))
                .map(|entry| Some(entry.session_generation))
        })
        .ok_or_else(target_changed)
    }

    /// The file a page's `get_state` answer puts under the tab, or `None` when the answer says nothing: it can be
    /// handled long after the tab went on in another session. One that differs from what the tab holds is read again.
    pub(in crate::pool) async fn stated_file(
        &self,
        tab: &str,
        lane: &LocalLane,
        file: Option<String>,
    ) -> Option<Option<String>> {
        let now = |pool: &mut Pool| {
            let entry = pool.entry(tab)?;
            let ours = entry.local_lane.as_ref().is_some_and(|l| l.same_lane(lane));
            (ours && entry.session_change.is_none())
                .then(|| (entry.session_generation, entry.session_file.clone()))
        };
        let before = self.with(now)?;
        if before.1.is_none() || before.1 == file {
            return Some(file);
        }
        let stated = state_file(lane, Duration::from_secs(5)).await?;
        let after = self.with(now)?;
        (after == before || after.1 == stated).then_some(stated)
    }

    /// Claims a change of the tab's session, in one step with everything that could refuse it. `target`: the session
    /// the command names.
    pub(in crate::pool) fn claim_session_change(
        &self,
        tab: &str,
        lane: &LocalLane,
        target: Option<&str>,
    ) -> R<SessionClaim> {
        let (done, _) = watch::channel(());
        let backend = self.with(|pool| pool.entry(tab).and_then(|e| e.backend));
        // From its first step on, an automatic retirement leaves the session alone.
        let opening = target.map(|path| Opening::begin(path, backend));
        // Read once, after the mark: a deletion that has not seen it is still under way here, or recorded.
        let refusal = target.and_then(|path| AcquireRefusal::for_file(path, None, backend));
        let claimed = self.with(|pool| {
            let entry = pool
                .entry(tab)
                .filter(|e| {
                    e.device.is_none()
                        && !e.hosted_view
                        && e.local_lane.as_ref().is_some_and(|l| l.same_lane(lane))
                })
                .ok_or_else(|| {
                    Fault::new("sidecar_not_connected", "The session is not connected")
                })?;
            if entry.session_change.is_some() || entry.switching_backend {
                return Err(changing());
            }
            let (seq, win) = (entry.seq, entry.win_id);
            let (from, generation) = (entry.session_file.clone(), entry.session_generation);
            // A delete that already found the tab's own session idle closes this tab next.
            if from
                .as_deref()
                .is_some_and(|path| crate::sessions::deleted::mutating(path, None))
            {
                return Err(AcquireRefusal::Mutating.fault());
            }
            if let Some(refusal) = refusal {
                return Err(refusal.fault());
            }
            if let Some(path) = target {
                match pool.find_owner(None, path) {
                    Some((_, owner)) if owner.tab_id != tab => {
                        return Err(Fault::new(
                            "session_owned_elsewhere",
                            "This session is already open in another tab.",
                        ));
                    }
                    Some(_) => {}
                    None => {
                        let owner = Owner {
                            tab_id: tab.to_owned(),
                            win_id: win,
                        };
                        pool.session_owners.insert(owner_key(None, path), owner);
                    }
                }
            }
            let token = pool.next_seq();
            let entry = pool.by_seq_mut(seq).expect("found above");
            entry.session_change = Some(SessionChange {
                token,
                target: target.map(str::to_owned),
                done,
            });
            entry.end_session_scope();
            Ok((seq, token, from, generation))
        });
        let (seq, token, from, generation) = match claimed {
            Ok(claimed) => claimed,
            Err(error) => {
                // Nothing was opened, so the session goes back to whoever looks after it. One being deleted right now
                // stays asked for (`Opening::drop`): an automatic retirement gives way to the person who chose it.
                if refusal != Some(AcquireRefusal::Mutating)
                    && let Some(opening) = opening
                {
                    opening.unasked();
                }
                return Err(error);
            }
        };
        Ok(SessionClaim {
            ctx: self.clone(),
            tab: tab.to_owned(),
            lane: lane.clone(),
            seq,
            token,
            from,
            generation,
            target: target.map(str::to_owned),
            opening,
            open: true,
        })
    }

    /// Who holds the session a refused switch named, as the page follows it there.
    pub(in crate::pool) fn session_holder(&self, tab: &str, path: &str) -> Value {
        self.with(|pool| match pool.find_owner(None, path) {
            Some((_, owner)) if owner.tab_id != tab => {
                if owner.win_id == crate::pool::peer::HOST {
                    json!({"ownerTabId":"","ownerWinId":0,"hosted":true})
                } else {
                    json!({"ownerTabId":owner.tab_id,"ownerWinId":owner.win_id})
                }
            }
            _ => Value::Null,
        })
    }
}

/// The file `get_state` names; `None` when the lane gave no answer.
async fn state_file(lane: &LocalLane, timeout: Duration) -> Option<Option<String>> {
    let command = LocalCommand::internal(json!({"type":"get_state"}));
    let answer = lane.command(command, timeout).await.ok()??;
    (answer["success"] == true).then(|| {
        answer["data"]["sessionFile"]
            .as_str()
            .filter(|file| !file.is_empty())
            .map(str::to_owned)
    })
}

/// Both sessions of a change under way. It ends only on what the omp says (`settle`), or with the tab or its process:
/// an answer that never came, or a cancelled caller, leaves the reading to a task of its own.
pub(in crate::pool) struct SessionClaim {
    ctx: Ctx,
    tab: String,
    lane: LocalLane,
    seq: u64,
    token: u64,
    from: Option<String>,
    generation: u64,
    target: Option<String>,
    opening: Option<Opening>,
    open: bool,
}

impl SessionClaim {
    /// Nothing was sent, or the lane declined it: the tab is where it was.
    pub async fn unchanged(mut self) -> R<()> {
        let from = self.from.clone();
        self.end(from).await
    }

    /// The command was answered. Whatever it said, the omp's own state names the session.
    pub async fn settle(mut self) -> R<()> {
        if self.over() {
            return self.stay().await;
        }
        match state_file(&self.lane, STATE_WAIT).await {
            Some(file) => self.end(file).await,
            None if self.over() => self.stay().await,
            None => Ok(()),
        }
    }

    /// The tab or its process is gone, so nothing will answer: a new process resumes the file the pool has.
    fn over(&self) -> bool {
        self.ctx.with(|pool| {
            pool.by_seq(self.seq).is_none_or(|entry| {
                entry
                    .local_lane
                    .as_ref()
                    .is_none_or(|lane| !lane.same_lane(&self.lane))
                    || matches!(entry.status.as_str(), "exited" | "error" | "asleep")
            })
        })
    }

    async fn stay(&mut self) -> R<()> {
        let file = self
            .ctx
            .with(|pool| pool.by_seq(self.seq).and_then(|e| e.session_file.clone()));
        self.end(file).await
    }

    async fn resolve(mut self) {
        let mut wait = Duration::from_millis(250);
        while !self.over() {
            if let Some(file) = state_file(&self.lane, STATE_WAIT).await {
                let _ = self.end(file).await;
                return;
            }
            tokio::time::sleep(wait).await;
            wait = (wait * 2).min(Duration::from_secs(10));
        }
        let _ = self.stay().await;
    }

    /// Registers `file` while the claim still holds both, then lets the other one go.
    async fn end(&mut self, file: Option<String>) -> R<()> {
        self.open = false;
        let live = self.ctx.with(|pool| {
            pool.by_seq(self.seq).is_some_and(|entry| {
                entry
                    .session_change
                    .as_ref()
                    .is_some_and(|change| change.token == self.token)
            })
        });
        let noted = if live {
            self.ctx.note_session_file(&self.tab, file.as_deref()).await
        } else {
            Ok(())
        };
        let opened = self.ctx.with(|pool| {
            let held = pool
                .by_seq(self.seq)
                .and_then(|entry| Some(owner_key(None, entry.session_file.as_deref()?)));
            let target = self.target.as_deref().map(|path| owner_key(None, path));
            let opened = held.is_some() && held == target;
            if let Some(key) = target
                && !opened
                && pool
                    .session_owners
                    .get(&key)
                    .is_some_and(|owner| owner.tab_id == self.tab)
            {
                pool.session_owners.remove(&key);
            }
            let left = file != self.from;
            if let Some(entry) = pool.by_seq_mut(self.seq) {
                let bump = left && entry.session_generation == self.generation;
                entry.session_change = None;
                if bump {
                    pool.leave_session(self.seq);
                }
            }
            opened
        });
        // Cancelled, refused by the omp or gone with the tab: the target was not opened, and nothing keeps it.
        if let Some(opening) = self.opening.take() {
            if opened {
                opening.opened();
            } else {
                opening.unasked();
            }
        }
        noted
    }
}

impl Drop for SessionClaim {
    fn drop(&mut self) {
        if !std::mem::take(&mut self.open) {
            return;
        }
        let rest = SessionClaim {
            ctx: self.ctx.clone(),
            tab: std::mem::take(&mut self.tab),
            lane: self.lane.clone(),
            seq: self.seq,
            token: self.token,
            from: self.from.take(),
            generation: self.generation,
            target: self.target.take(),
            opening: self.opening.take(),
            open: true,
        };
        crate::pool::spawn(rest.resolve());
    }
}
