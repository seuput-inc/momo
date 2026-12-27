//! Disk care for a shell-owned core. Use the same clock and measured state as a hosted
//! launch. Timers and the page join one run, even when the initiating caller disappears.
use super::run_state::RunState;
use super::{
    CARE, Care, Pressure, cache_policy, first_run, rules, run_state, sizes, temp_sweep, tree, usage,
};
use crate::clock::now_ms;
use crate::git::read::blocking;
use crate::relock::Relock;
use crate::server::{Fault, Scope};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;
use tokio::sync::watch;

const PRESSURE_FREE_BYTES: u64 = 12 * 1024 * 1024 * 1024;
/// Even a finished item may need another incremental build right away.
pub const MIN_ARTIFACT_IDLE_MS: u64 = 2 * 3_600_000;
const CHANNEL: &str = "disk-care:state";
type Receipt = watch::Receiver<Option<Result<Value, Fault>>>;
type SessionFiles = fn(PathBuf) -> crate::server::Closing<'static, Option<Vec<String>>>;
type WorkspaceSweep =
    fn(Scope, u64) -> crate::server::Closing<'static, Result<(u64, usize), Fault>>;
struct DesktopHooks {
    artifacts: WorkspaceSweep,
    worktrees: WorkspaceSweep,
    sessions: SessionFiles,
    paired: fn(&str, &Value),
}
static HOOKS: OnceLock<DesktopHooks> = OnceLock::new();

/// Install the higher layer's live index projection. A missing or unavailable
/// index keeps every terminal's history.
pub fn bind_desktop(
    sessions: SessionFiles,
    artifacts: WorkspaceSweep,
    worktrees: WorkspaceSweep,
    paired: fn(&str, &Value),
) {
    let _ = HOOKS.set(DesktopHooks {
        sessions,
        artifacts,
        worktrees,
        paired,
    });
}

fn broadcast(view: Value) {
    if let Some(hooks) = HOOKS.get() {
        (hooks.paired)(CHANNEL, &view);
    }
    crate::ipc::pages::broadcast(CHANNEL, view);
}

pub(super) fn prune_inputs(scope: &Scope) -> Result<u64, Fault> {
    tree::live(scope)?;
    let bytes =
        momo_checks::check::prune_idle_inputs(&momo_checks::check::checks_dir(), now_ms(), || {
            scope.cancelled()
        });
    tree::live(scope)?;
    Ok(bytes)
}

pub(super) struct Desktop {
    profile: PathBuf,
    automatic: bool,
    isolated: bool,
    pub(super) scope: Scope,
    state: Mutex<State>,
    log: Box<dyn Fn(Value) + Send + Sync>,
}

struct State {
    saved: RunState,
    running: Option<Receipt>,
}

impl State {
    fn view(&self, automatic: bool) -> Value {
        json!({
            "automatic":automatic, "running":self.running.is_some(),
            "usage":self.saved.usage, "lastRun":self.saved.last_run
        })
    }
}

/// One owner per desktop generation. A replacement process reads the last completed
/// run again and keeps the original daily deadline.
pub fn open_desktop(
    profile: &Path,
    automatic: bool,
    isolated: bool,
    log: impl Fn(Value) + Send + Sync + 'static,
) -> Result<(), Fault> {
    let saved = run_state::read(profile);
    let (trigger, delay) = first_run(saved.last_run["endedAt"].as_u64(), now_ms());
    let mut slot = CARE.relock();
    if let Some(owner) = slot.as_ref() {
        match owner {
            Care::Desktop(service) if service.profile == profile => return Ok(()),
            Care::Hosted(port) if port.is_closed() => {}
            _ => return Err(Fault::new("instance_open", "Disk care is already running")),
        }
    }
    let owner = Care::Desktop(Arc::new(Desktop {
        profile: profile.to_owned(),
        automatic,
        isolated,
        scope: Scope::detached(),
        state: Mutex::new(State {
            saved,
            running: None,
        }),
        log: Box::new(log),
    }));
    *slot = Some(owner.clone());
    if automatic {
        let pressure = Pressure {
            folders: vec![crate::paths::momo_home(), profile.to_owned()],
            below_bytes: PRESSURE_FREE_BYTES,
        };
        owner.schedule(trigger, delay, Some(pressure));
    }
    Ok(())
}

pub async fn close_desktop() {
    let receipt = {
        let mut slot = CARE.relock();
        let Some(Care::Desktop(service)) = slot.as_ref() else {
            return;
        };
        let state = service.state.relock();
        service.scope.cancel();
        let receipt = state.running.clone();
        drop(state);
        slot.take();
        receipt
    };
    if let Some(mut done) = receipt {
        let _ = done.wait_for(Option::is_some).await;
    }
}

#[derive(Default)]
struct Tally {
    actions: Vec<Value>,
    failed: usize,
    kept: usize,
    freed: u64,
}

impl Tally {
    fn add(&mut self, kind: &str, bytes: u64, count: usize) {
        self.freed += bytes;
        self.actions
            .push(json!({"kind":kind, "bytes":bytes, "count":count}));
    }
}

impl Desktop {
    pub(super) fn state(&self) -> Value {
        self.state.relock().view(self.automatic)
    }

    fn report(&self, message: &str, details: Value) {
        (self.log)(json!({"source":"disk-care", "message":message, "details":details}));
    }

    pub(super) fn pressure(self: &Arc<Self>, free: u64) {
        if !self.scope.cancelled() {
            self.report("pressure", json!({"freeBytes":free}));
            self.start("pressure");
        }
    }

    fn start(self: &Arc<Self>, trigger: &'static str) -> Receipt {
        let mut state = self.state.relock();
        if self.scope.cancelled() {
            return watch::channel(Some(Err(Fault::cancelled()))).1;
        }
        if let Some(receipt) = &state.running {
            return receipt.clone();
        }
        let (send, receipt) = watch::channel(None);
        state.running = Some(receipt.clone());
        broadcast(state.view(self.automatic));
        let service = self.clone();
        tokio::spawn(async move {
            let result = service.perform(trigger).await;
            let mut state = service.state.relock();
            state.running.take();
            if service.scope.cancelled() {
                send.send_replace(Some(Err(Fault::cancelled())));
                return;
            }
            let view = state.view(service.automatic);
            broadcast(view.clone());
            send.send_replace(Some(result.map(|()| view)));
        });
        receipt
    }

    pub(super) async fn run(self: &Arc<Self>, trigger: &'static str) -> Result<Value, Fault> {
        tree::live(&self.scope)?;
        let mut receipt = self.start(trigger);
        tokio::select! {
            biased;
            _ = self.scope.on_cancel() => Err(Fault::cancelled()),
            result = receipt.wait_for(Option::is_some) => {
                result.map_err(Fault::internal)?.clone().ok_or_else(Fault::cancelled)?
            }
        }
    }

    async fn perform(&self, trigger: &str) -> Result<(), Fault> {
        tree::live(&self.scope)?;
        let started = now_ms();
        let mut tally = Tally::default();
        let checks = self.automatic && !self.isolated;
        if checks {
            // Match src/shared/disk-care.ts. Under pressure, reclaim idle builds
            // before the heavy command admission floor is reached.
            if let Some(hooks) = HOOKS.get() {
                let idle = if trigger == "pressure" {
                    MIN_ARTIFACT_IDLE_MS
                } else {
                    3 * 24 * 3_600_000
                };
                for (kind, run, grace) in [
                    ("worktree-landed", hooks.worktrees, MIN_ARTIFACT_IDLE_MS),
                    ("artifacts", hooks.artifacts, idle),
                ] {
                    if kind == "artifacts" && cfg!(windows) {
                        continue;
                    }
                    tree::live(&self.scope)?;
                    let sweep = tokio::select! {
                        _ = self.scope.on_cancel() => return Err(Fault::cancelled()),
                        result = run(self.scope.clone(), started.saturating_sub(grace)) => result,
                    };
                    match sweep {
                        Ok((bytes, count)) if count > 0 => {
                            self.report(kind, json!({"bytes":bytes,"count":count}));
                            tally.add(kind, bytes, count);
                        }
                        Ok(_) => {}
                        Err(error) => {
                            tally.failed += 1;
                            self.report("failed", json!({"step":kind,"error":error.message}));
                        }
                    }
                }
            }
            let profile = self.profile.clone();
            let scope = self.scope.clone();
            let (inputs, temp) = blocking(move || {
                tree::live(&scope)?;
                let file = profile.join("disk-care/cleanup.json");
                let temp = rules::read_state(&file, now_ms())
                    .ok()
                    .filter(|state| state.may_remove())
                    .map(|_| temp_sweep::sweep(&std::env::temp_dir(), SystemTime::now()));
                let inputs = prune_inputs(&scope)?;
                Ok::<_, Fault>((inputs, temp))
            })
            .await??;
            if temp.is_some() {
                self.terminal_history(&mut tally).await?;
            }
            if let Some(sweep) = temp.filter(|s| s.removed > 0) {
                self.report("app-temp", json!(sweep));
                tally.add("app-temp", sweep.bytes, sweep.removed);
            }
            if inputs > 0 {
                self.report("check-inputs", json!({"bytes":inputs}));
                tally.add("check-inputs", inputs, 1);
            }
        }

        tree::live(&self.scope)?;
        let cwd = std::env::current_dir()
            .map_err(Fault::io)?
            .to_string_lossy()
            .into_owned();
        let file = self.profile.join("disk-care/sizes.json");
        let (reading, reused) = blocking(move || sizes::open(&file, now_ms() as f64)).await?;
        let caches = if self.isolated {
            Vec::new()
        } else {
            match cache_policy::system_caches(cwd.clone(), &self.scope).await {
                Ok(caches) => caches,
                Err(error) => {
                    tally.failed += 1;
                    self.report("failed", json!({"step":"caches","error":error.message}));
                    Vec::new()
                }
            }
        };
        let mut holds = None;
        for item in &caches {
            tree::live(&self.scope)?;
            if let Err(error) = self.cache(item, reading, &mut holds, &mut tally).await {
                tally.failed += 1;
                self.report(
                    "failed",
                    json!({"step":item.cache.action,"path":item.dir,"error":error.message}),
                );
            }
        }

        tree::live(&self.scope)?;
        let usage = usage::desktop(
            &self.profile,
            reading,
            cwd,
            &caches,
            self.isolated,
            checks,
            &self.scope,
        )
        .await;
        let scope = self.scope.clone();
        let measured = match usage {
            Ok(usage) => {
                self.report("usage", json!({"reused":reused}));
                if let Err(error) =
                    blocking(move || sizes::save(reading, now_ms() as f64, &scope)).await?
                {
                    tally.failed += 1;
                    self.report("failed", json!({"step":"usage","error":error.message}));
                }
                usage
            }
            Err(error) => {
                tally.failed += 1;
                self.report("failed", json!({"step":"usage","error":error.message}));
                self.state.relock().saved.usage.clone()
            }
        };
        tree::live(&self.scope)?;
        let saved = RunState {
            usage: measured,
            last_run: json!({
                "trigger":trigger, "startedAt":started, "endedAt":now_ms(),
                "actions":tally.actions, "freedBytes":tally.freed,
                "kept":tally.kept, "failed":tally.failed
            }),
        };
        self.report("run", saved.last_run.clone());
        self.state.relock().saved = saved.clone();
        let profile = self.profile.clone();
        let scope = self.scope.clone();
        blocking(move || {
            tree::live(&scope)?;
            run_state::save(&profile, &saved)
        })
        .await?
    }

    async fn terminal_history(&self, tally: &mut Tally) -> Result<(), Fault> {
        let Some(hooks) = HOOKS.get() else {
            return Ok(());
        };
        let sessions = tokio::select! {
            biased;
            _ = self.scope.on_cancel() => return Err(Fault::cancelled()),
            files = tokio::time::timeout(std::time::Duration::from_secs(60), (hooks.sessions)(self.profile.clone())) => files.ok().flatten(),
        };
        let Some(sessions) = sessions else {
            return Ok(());
        };
        let folder = self.profile.join(crate::termhistory::FOLDER);
        let scope = self.scope.clone();
        let swept = blocking(move || {
            tree::live(&scope)?;
            Ok::<_, Fault>(crate::termhistory::sweep(
                &folder,
                Some(&sessions),
                SystemTime::now(),
            ))
        })
        .await??;
        if swept.removed > 0 {
            tally.add("terminal-history", swept.bytes, swept.removed);
            self.report("terminal-history", json!(swept));
        }
        Ok(())
    }

    async fn cache(
        &self,
        item: &cache_policy::Located,
        reading: u64,
        holds: &mut Option<cache_policy::Holds>,
        tally: &mut Tally,
    ) -> Result<(), Fault> {
        let bytes = |reading| {
            let scope = self.scope.clone();
            let dir = item.dir.clone();
            blocking(move || sizes::bytes(reading, &dir, true, &scope).map(|s| s.bytes))
        };
        let before = bytes(Some(reading)).await??;
        if before <= item.cache.max_bytes {
            return Ok(());
        }
        if item.cache.check_processes && holds.is_none() {
            *holds = Some(cache_policy::system_holds(&self.scope).await?);
        }
        let reason = match holds.as_ref().and_then(|h| h.reason(item.cache.part)) {
            Some(reason) => Some(reason),
            None => cache_policy::clear_system(item, self.scope.clone()).await?,
        };
        if let Some(reason) = reason {
            tally.kept += 1;
            self.report("kept", json!({"path":item.dir,"reason":reason}));
        } else {
            let freed = before.saturating_sub(bytes(None).await??);
            tally.add(item.cache.action, freed, 1);
            self.report(item.cache.action, json!({"path":item.dir,"bytes":freed}));
        }
        Ok(())
    }
}
