//! This computer's Terminal panel terminals (B3-41, was main's `terminal/ipc.ts` `bindLocal`, `requests.ts` and the
//! restore and checkpoint half of `history.ts`). The PTYs run in the stock helper's terminals worker
//! (`stock/`, stock `PtySession`); this module keeps whose they are and asks that worker.
//!
//! An owner is `<owner window id>:<tab id>` (`terminalOwnerKey`): a tab's terminals are one set whichever window shows
//! it, kept until the tab is released or its owner window closes (`ipc/terminal.rs`, told by the pool). A request binds
//! its owner first, in the tick it was admitted, so a release that comes while the request waits (the SSH program, a
//! restore, the worker starting) wins: the request then answers nothing and leaves no terminal (P89).
//!
//! History across a restart (D92): the first request of a tab on a session file in this launch brings that session's
//! saved terminals back (`terminal.restore`, before the request), and while such terminals live the worker is asked for
//! the ones that changed (`terminal.checkpoints`, held there until one changes) at most every [`CHECKPOINT`]. A quit
//! takes one last pass over all of them ([`Terminals::save_for_quit`]), waits until the worker's history writer has
//! it on disk, and from then on nothing is disposed: the terminals end with the worker and keep their history for the
//! next launch.

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use momo_base::relock::Relock;
use serde_json::{Map, Value, json};
use tokio::sync::OnceCell;

use crate::server::Fault;

/// Rest between two checkpoint passes while terminals keep writing.
pub const CHECKPOINT: Duration = Duration::from_secs(5);
/// How long one pass waits in the worker for a terminal to change before it asks again.
pub const HOLD: Duration = Duration::from_secs(50);
/// The quit's last pass, bounded so a stuck worker never holds the exit.
pub const QUIT_SAVE: Duration = Duration::from_secs(3);
/// One request's bound, as main's stock helper requests had.
const REQUEST: Duration = Duration::from_secs(30);

pub type Answer = Pin<Box<dyn Future<Output = Result<Value, Fault>> + Send>>;
pub type Settled = Pin<Box<dyn Future<Output = bool> + Send>>;

/// The terminals worker as this module asks it; the production one is the desktop host's (`stock::desktop`).
pub trait Worker: Send + Sync + 'static {
    fn request(&self, method: &'static str, params: Value, timeout: Duration) -> Answer;
    /// Waits, at most `limit`, until the history its answers so far carried is on disk; whether all of it is. The
    /// worker's reader hands checkpoints to a writer of their own and answers before they are written.
    fn settle(&self, limit: Duration) -> Settled;
}

/// The desktop host's terminals worker, once main has bound the host to this core.
pub struct Desktop;

impl Worker for Desktop {
    fn request(&self, method: &'static str, params: Value, timeout: Duration) -> Answer {
        Box::pin(async move {
            let (host, events) = crate::stock::desktop().ok_or_else(|| {
                Fault::new("terminal_unavailable", "Terminal service is not connected")
            })?;
            crate::stock::request_in_process(&events, host, method, &params, timeout).await
        })
    }

    fn settle(&self, limit: Duration) -> Settled {
        Box::pin(async move {
            tokio::task::spawn_blocking(move || crate::stock::history_writer::flush(limit))
                .await
                .unwrap_or(false)
        })
    }
}

/// History's settings: the profile's folder and the restored line in the app's language now.
pub struct History {
    pub user_data: PathBuf,
    pub notice: Box<dyn Fn() -> String + Send + Sync>,
}

/// What a request runs against: the owner key, the folder a new terminal starts in, the tab's session file (`None`: no
/// session at all, the quick terminal; `Some("")`: none yet) and the variables every terminal gets.
pub struct Local {
    pub owner: String,
    pub cwd: String,
    pub session: Option<String>,
    pub env: Map<String, Value>,
    /// The page that asks (its size lease, `terminal.pageRequest`).
    pub viewer: i64,
}

#[derive(Default)]
struct State {
    /// The owners bound now, each with the token of its binding.
    owners: HashMap<String, u64>,
    next: u64,
    /// Bumped at each disposal of an owner's terminals: a request that was on its way then must not leave one.
    generations: HashMap<String, u64>,
    /// Each owner's restore, run once before its first request in this launch.
    restoring: HashMap<String, Arc<OnceCell<()>>>,
    history: Option<Arc<History>>,
    watching: bool,
    quitting: bool,
    runtime: Option<tokio::runtime::Handle>,
}

pub struct Terminals {
    worker: Arc<dyn Worker>,
    state: Mutex<State>,
}

/// This computer's terminals.
pub fn local() -> &'static Arc<Terminals> {
    static LOCAL: LazyLock<Arc<Terminals>> = LazyLock::new(|| Terminals::new(Arc::new(Desktop)));
    &LOCAL
}

impl Terminals {
    pub fn new(worker: Arc<dyn Worker>) -> Arc<Self> {
        Arc::new(Self {
            worker,
            state: Mutex::default(),
        })
    }

    /// Turns history on (`None`: off). A new configuration is a new launch's: no pass runs, nothing is quitting.
    pub fn configure(&self, history: Option<History>) {
        let mut state = self.state.relock();
        state.history = history.map(Arc::new);
        state.quitting = false;
    }

    /// The owners whose terminals run now.
    pub fn owners(&self) -> Vec<String> {
        self.state.relock().owners.keys().cloned().collect()
    }

    /// Binds `owner` (once) and returns the token its request checks before answering.
    pub fn bind(&self, owner: &str) -> (u64, u64) {
        let mut state = self.state.relock();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            state.runtime.get_or_insert(handle);
        }
        let generation = state.generations.get(owner).copied().unwrap_or(0);
        if let Some(token) = state.owners.get(owner) {
            return (*token, generation);
        }
        state.next += 1;
        let token = state.next;
        state.owners.insert(owner.to_owned(), token);
        (token, generation)
    }

    fn bound(&self, owner: &str, token: u64) -> bool {
        self.state.relock().owners.get(owner) == Some(&token)
    }

    /// One operation on `local`'s terminals, bound as `binding` (`bind`). An owner released meanwhile answers `[]`
    /// and keeps nothing of what the worker made for it.
    pub async fn request(
        self: &Arc<Self>,
        local: Local,
        operation: Value,
        binding: (u64, u64),
        now: i64,
    ) -> Result<Value, Fault> {
        let (token, generation) = binding;
        let owner = local.owner.as_str();
        if !self.bound(owner, token) {
            return Ok(json!([]));
        }
        let env = Value::Object(local.env);
        if let Some(session) = local.session.as_deref().filter(|s| !s.is_empty()) {
            let cell = self
                .state
                .relock()
                .restoring
                .entry(owner.to_owned())
                .or_default()
                .clone();
            cell.get_or_init(|| self.restore(owner, &local.cwd, &env, session))
                .await;
            if self.closed(owner, generation) {
                return Ok(json!([]));
            }
            self.watch();
        }
        let mut params = json!({
            "owner": owner, "cwd": local.cwd, "operation": operation, "env": env,
            "viewer": local.viewer, "now": now,
        });
        // The worker reads "" as no session file.
        if let Some(session) = local.session {
            params["session"] = session.into();
        }
        let result = self
            .worker
            .request("terminal.pageRequest", params, REQUEST)
            .await?;
        if self.closed(owner, generation) || !self.bound(owner, token) {
            return Ok(json!([]));
        }
        Ok(result)
    }

    /// The owner's terminals were let go since `generation`: whatever was restored or created for it goes too.
    fn closed(&self, owner: &str, generation: u64) -> bool {
        let now = self
            .state
            .relock()
            .generations
            .get(owner)
            .copied()
            .unwrap_or(0);
        if now == generation {
            return false;
        }
        self.dispose(owner);
        true
    }

    /// Ends every bound owner `matches` names (a released tab, a closed window).
    pub fn release(&self, matches: impl Fn(&str) -> bool) {
        let gone: Vec<String> = {
            let mut state = self.state.relock();
            let gone = state
                .owners
                .keys()
                .filter(|owner| matches(owner))
                .cloned()
                .collect::<Vec<_>>();
            for owner in &gone {
                state.owners.remove(owner);
            }
            gone
        };
        for owner in gone {
            self.dispose(&owner);
        }
    }

    /// Ends `owner`'s terminals; the worker's reader removes their saved history. During a quit nothing is ended.
    fn dispose(&self, owner: &str) {
        let runtime = {
            let mut state = self.state.relock();
            if state.quitting {
                return;
            }
            *state.generations.entry(owner.to_owned()).or_default() += 1;
            state.runtime.clone()
        };
        let request = self
            .worker
            .request("terminal.dispose", json!({"owner": owner}), REQUEST);
        if let Some(runtime) = runtime {
            runtime.spawn(async move {
                let _ = request.await;
            });
        }
    }

    /// `session`'s saved terminals back in `owner`'s worker. Never fails the request it runs before.
    async fn restore(&self, owner: &str, cwd: &str, env: &Value, session: &str) {
        let Some(history) = ({
            let state = self.state.relock();
            state.history.clone().filter(|_| !state.quitting)
        }) else {
            return;
        };
        let dir = history.user_data.join(momo_base::termhistory::FOLDER);
        let listed = session.to_owned();
        let saved = tokio::task::spawn_blocking(move || {
            momo_base::termhistory::list(&dir, &listed, std::time::SystemTime::now())
        })
        .await
        .unwrap_or_default();
        if saved.is_empty() {
            return;
        }
        let shells = crate::stock::terminal_shells().await.unwrap_or_default();
        let terminals: Vec<Value> = saved
            .into_iter()
            .filter_map(|record| {
                let shell = record.shell.clone();
                let mut row = serde_json::to_value(record).ok()?;
                let fields = row.as_object_mut()?;
                fields.remove("session");
                fields.remove("shell");
                if let Some(found) = shell.and_then(|path| {
                    shells
                        .as_array()?
                        .iter()
                        .find(|item| item["path"] == path.as_str())
                        .cloned()
                }) {
                    fields.insert("shell".into(), found);
                }
                Some(row)
            })
            .collect();
        let params = json!({
            "owner": owner, "cwd": cwd, "env": env, "session": session,
            "userData": history.user_data, "notice": (history.notice)(), "terminals": terminals,
        });
        if let Err(fault) = self
            .worker
            .request("terminal.restore", params, REQUEST)
            .await
        {
            eprintln!(
                "[terminal] couldn't restore terminal history: {}",
                fault.message
            );
        }
    }

    /// Runs the checkpoint passes while the terminals worker lives; a failed pass stops them until the next request.
    fn watch(self: &Arc<Self>) {
        let (user_data, runtime) = {
            let mut state = self.state.relock();
            let (Some(history), Some(runtime)) = (&state.history, &state.runtime) else {
                return;
            };
            if state.watching || state.quitting {
                return;
            }
            let found = (history.user_data.clone(), runtime.clone());
            state.watching = true;
            found
        };
        let this = self.clone();
        runtime.spawn(async move {
            let params = json!({"userData": user_data, "waitMs": HOLD.as_millis() as u64});
            loop {
                if this.state.relock().quitting {
                    break;
                }
                let pass = this
                    .worker
                    .request(
                        "terminal.checkpoints",
                        params.clone(),
                        HOLD + Duration::from_secs(10),
                    )
                    .await;
                if pass.is_err() || this.state.relock().quitting {
                    break;
                }
                tokio::time::sleep(CHECKPOINT).await;
            }
            this.state.relock().watching = false;
        });
    }

    /// The quit's last pass over every terminal, returning once what it saved is on disk (both within [`QUIT_SAVE`]);
    /// from now on nothing is disposed.
    pub async fn save_for_quit(&self) {
        let user_data = {
            let mut state = self.state.relock();
            if state.quitting {
                return;
            }
            state.quitting = true;
            // No pass runs: no worker holds a terminal of a session, and none is started now.
            match (&state.history, state.watching) {
                (Some(history), true) => Some(history.user_data.clone()),
                _ => None,
            }
        };
        let started = tokio::time::Instant::now();
        if let Some(user_data) = user_data {
            let pass = self.worker.request(
                "terminal.checkpoints",
                json!({"userData": user_data, "all": true}),
                QUIT_SAVE,
            );
            let _ = tokio::time::timeout(QUIT_SAVE, pass).await;
        }
        // The pass answers once the worker's reader has handed its checkpoints to the history writer, before they
        // are written: the quit waits for them in what is left of the bound. Without a pass it still waits for what
        // the writer holds, the removal of the last terminal closed among it, so a closed terminal never comes back.
        let left = QUIT_SAVE.saturating_sub(started.elapsed());
        let _ = tokio::time::timeout(left, self.worker.settle(left)).await;
    }
}

#[cfg(test)]
mod tests;
