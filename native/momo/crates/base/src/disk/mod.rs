//! Disk care's disk work and gits (was the logic of `src/main/disk/`): folder sizes and the reading kept between runs
//! (`sizes`), which ignored paths a project makes again (`regenerable`), a worktree's facts (`facts`), restoring
//! what an earlier Momo saved and dropping build output (`saved`), a workspace's real removal (`removal`), the
//! automatic cleanup rules (`rules`), clearing a tool's cache (`cache`) and a session's scratch folder
//! (`scratch`), each step one request main sends (`disk.*`). Main keeps the order of the steps, the saved
//! records and last run, open tabs and removal claims, the secret check (the central redactor is TypeScript),
//! the repository lock around each step, and the profile and session paths. The core locates tool caches
//! and checks which processes need them. A git request carries main's runner (`git`); a cancelled request starts no more disk work and
//! no git, and answers only once the call the system already has returned and every git it ran exited (`tree::live`,
//! each worker holds the request's scope).

mod cache;
mod cache_policy;
pub mod cleanup;
pub mod deferred;
pub mod full;
use crate::relock::Relock;
pub use cleanup::holds as cleanup_holds;
mod facts;
pub mod history_usage;
pub mod local_files;
mod provenance;
mod regenerable;
pub mod removal;
pub use cleanup::saved_branch;
#[cfg(test)]
pub use removal::tests as removal_tests_support;
pub use removal::{Expected, remove_clean};
pub mod rules;
mod run_state;
mod saved;
mod saved_records;
pub use saved_records::saved_folder;
pub mod saves;
mod scratch;
pub use scratch::owners::KIND as SCRATCH_OWNERS;
mod sizes;
pub mod space;
mod temp_sweep;
pub mod tree;
mod usage;

use crate::{handle, with_git};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::git::read::blocking;
use crate::git::run::Git;
use crate::ipc::{Handled, IpcContext};
use crate::ports::Port;
use crate::run::Runner;
use crate::server::{Fault, Registry, Reply};

fn random_token() -> Result<String, Fault> {
    let mut raw = [0u8; 16];
    crate::sys::random(&mut raw).map_err(Fault::io)?;
    Ok(crate::hex(&raw))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OpenParams {
    file: String,
    /// Main's clock (tests move it).
    now: f64,
}

#[derive(Serialize)]
struct Opened {
    reading: u64,
    reused: bool,
}

/// `reading` none: a full walk that keeps nothing. `path` resolved by main.
#[derive(Deserialize)]
struct BytesParams {
    reading: Option<u64>,
    path: String,
    reuse: bool,
}

#[derive(Deserialize)]
struct SaveSizesParams {
    reading: u64,
    now: f64,
}

#[derive(Deserialize)]
struct WorktreeParams {
    git: Runner,
    worktree: String,
}

#[derive(Deserialize)]
struct ActivityParams {
    git: Runner,
    worktree: String,
    activity: facts::Activity,
}

#[derive(Deserialize)]
struct DropParams {
    worktree: String,
    entries: Vec<saved::Droppable>,
}

#[derive(Deserialize)]
struct ScratchRoot {
    root: std::path::PathBuf,
}

#[derive(Deserialize)]
struct ScratchIdle {
    dir: String,
    known: bool,
    now: f64,
    days: u32,
}

#[derive(Deserialize)]
struct ScratchSessions {
    candidates: Option<Vec<scratch::SessionCopies>>,
    idle: bool,
}

#[derive(Deserialize)]
struct ScratchParams {
    dir: String,
    running: Option<bool>,
    sessions: Vec<String>,
}

#[derive(Deserialize)]
struct CheckoutParams {
    git: Runner,
    #[serde(flatten)]
    record: saved::Checkout,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AtomicWrite {
    file: std::path::PathBuf,
    mode: Option<u32>,
    dir_mode: Option<u32>,
}

pub fn register(registry: &mut Registry) {
    run_state::register(registry);
    saves::register(registry);
    handle!(registry, "disk.writeAtomic", |call| async move {
        let write: AtomicWrite = call.params()?;
        let bytes = call
            .bin
            .ok_or_else(|| Fault::invalid_params("missing file contents"))?;
        let written = blocking(move || {
            tree::write_atomic(
                &write.file,
                &bytes,
                write.mode,
                write.dir_mode.unwrap_or(0o777),
                &call.scope,
            )
        })
        .await?
        .map_err(tree::write_fault)?;
        if !written {
            return Err(Fault::cancelled());
        }
        Reply::json(&())
    });
    registry.add("disk.usage", |call| Box::pin(usage::handle(call)));
    registry.add("disk.spaceScan", |call| Box::pin(space::scan(call)));
    registry.add("disk.cleanupScan", |call| Box::pin(cleanup::handle(call)));
    removal::register(registry);
    provenance::register(registry);
    rules::register(registry);
    temp_sweep::register(registry);
    registry.add("disk.spaceSnapshot", |call| {
        Box::pin(space::read_snapshot(call))
    });
    registry.add("disk.historyUsage", |call| {
        Box::pin(history_usage::handle(call))
    });
    saved_records::register(registry);
    handle!(registry, "disk.sizesOpen", |call| async move {
        let OpenParams { file, now } = call.params()?;
        let (reading, reused) =
            blocking(move || sizes::open(std::path::Path::new(&file), now)).await?;
        Reply::json(&Opened { reading, reused })
    });
    handle!(registry, "disk.sizesBytes", |call| async move {
        let BytesParams {
            reading,
            path,
            reuse,
        } = call.params()?;
        let scope = call.scope;
        let walked = blocking(move || sizes::bytes(reading, &path, reuse, &scope)).await??;
        Reply::json(&walked)
    });
    handle!(registry, "disk.sizesSave", |call| async move {
        let SaveSizesParams { reading, now } = call.params()?;
        let scope = call.scope;
        blocking(move || sizes::save(reading, now, &scope)).await??;
        Reply::json(&())
    });
    registry.add("disk.processFolders", |call| {
        Box::pin(async move { Reply::json(&facts::process_folders(&call.scope).await?) })
    });
    with_git!(registry, "disk.worktreeFiles", WorktreeParams { git, worktree }
        => facts::files(&git, &worktree));
    with_git!(registry, "disk.inProgress", WorktreeParams { git, worktree }
        => facts::in_progress(&git, &worktree));
    handle!(registry, "disk.lastActivity", |call| async move {
        let ActivityParams {
            git,
            worktree,
            activity,
        } = call.params()?;
        let scope = call.scope.clone();
        let git = Git::new(git, call.scope);
        Reply::json(&facts::last_activity(&git, &worktree, activity, &scope).await?)
    });
    handle!(registry, "disk.dropArtifacts", |call| async move {
        let DropParams { worktree, entries } = call.params()?;
        let scope = call.scope;
        Reply::json(&blocking(move || saved::drop_entries(&worktree, entries, &scope)).await??)
    });
    handle!(registry, "disk.pruneCheckInputs", |call| async move {
        let scope = call.scope;
        let bytes = blocking(move || {
            tree::live(&scope)?;
            let bytes = momo_checks::check::prune_idle_inputs(
                &momo_checks::check::checks_dir(),
                crate::clock::now_ms(),
                || scope.cancelled(),
            );
            tree::live(&scope)?;
            Ok::<_, crate::server::Fault>(bytes)
        })
        .await??;
        Reply::json(&bytes)
    });
    registry.add("disk.locateCaches", |call| {
        Box::pin(cache_policy::locate(call))
    });
    registry.add("disk.cacheHolds", |call| {
        Box::pin(cache_policy::holds(call))
    });
    registry.add("disk.clearCache", |call| {
        Box::pin(cache_policy::clear(call))
    });
    handle!(registry, "disk.scratchTags", |call| async move {
        let ScratchRoot { root } = call.params()?;
        let scope = call.scope;
        Reply::json(&blocking(move || scratch::tags(&root, &scope)).await??)
    });
    handle!(registry, "disk.scratchSessions", |call| async move {
        let ScratchSessions { candidates, idle } = call.params()?;
        let scope = call.scope;
        blocking(move || Reply::json(&scratch::sessions(candidates.as_deref(), idle, &scope)?))
            .await?
    });
    handle!(registry, "disk.scratchIdle", |call| async move {
        let ScratchIdle {
            dir,
            known,
            now,
            days,
        } = call.params()?;
        let scope = call.scope;
        Reply::json(&blocking(move || scratch::idle(&dir, known, now, days, &scope)).await??)
    });
    handle!(registry, "disk.scratchSweep", |call| async move {
        let ScratchParams {
            dir,
            sessions,
            running,
        } = call.params()?;
        scratch::check_processes(running)?;
        let scope = call.scope;
        Reply::json(&blocking(move || scratch::sweep(&dir, &sessions, &scope)).await??)
    });
    with_git!(registry, "disk.restoreCheckout", CheckoutParams { git, record }
        => saved::checkout(&git, record));
    handle!(registry, "disk.volumeFreeBytes", |call| async move {
        Reply::json(&volume_free_bytes(call.params()?).await?)
    });
    // Install the port before the first run's state push can follow the open.
    registry.add("disk.carePort", |call| {
        crate::server::at_once(bind_care(call))
    });
}

#[derive(Deserialize)]
struct CarePortParams {
    port: u64,
    state: Value,
    now: u64,
    pressure: Option<Pressure>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pressure {
    folders: Vec<PathBuf>,
    below_bytes: u64,
}

async fn volume_free_bytes(folders: Vec<PathBuf>) -> Result<Option<u64>, Fault> {
    blocking(move || {
        folders
            .iter()
            .filter_map(|f| momo_checks::disk_space(f).map(|(bytes, _)| bytes))
            .min()
    })
    .await
}

static CARE_PORT: LazyLock<Mutex<Option<Arc<Port<Value>>>>> = LazyLock::new(Default::default);

const FIRST_DELAY_MS: u64 = 2 * 60_000;
const DAILY_MS: u64 = 24 * 60 * 60_000;
const LAUNCH_THROTTLE_MS: u64 = 20 * 60 * 60_000;
const PRESSURE_CHECK_MS: u64 = 5 * 60_000;
const PRESSURE_RERUN_MS: u64 = 30 * 60_000;

fn can_check_pressure(state: &Value, now: u64) -> bool {
    state["running"] != true
        && state["lastRun"]["endedAt"]
            .as_u64()
            .is_none_or(|ended| now.saturating_sub(ended) >= PRESSURE_RERUN_MS)
}

/// A recent run skips the launch sweep and keeps the next day's due time.
fn first_run(ended: Option<u64>, now: u64) -> (&'static str, u64) {
    match ended {
        Some(at) if now.saturating_sub(at) < LAUNCH_THROTTLE_MS => (
            "daily",
            at.saturating_add(DAILY_MS)
                .saturating_sub(now)
                .max(FIRST_DELAY_MS),
        ),
        _ => ("launch", FIRST_DELAY_MS),
    }
}

fn bind_care(call: crate::server::Call) -> Result<Reply, Fault> {
    let CarePortParams {
        port,
        state,
        now,
        pressure,
    } = call.params()?;
    let mut slot = CARE_PORT.relock();
    if slot
        .as_ref()
        .is_some_and(|open| open.id() == port && open.serves(&call.events))
    {
        return Reply::json(&());
    }
    let automatic = state["automatic"] == true;
    let (trigger, delay) = first_run(state["lastRun"]["endedAt"].as_u64(), now);
    let opened = Port::open(&call.events, port, state)?;
    if let Some(prev) = slot.replace(opened.clone()) {
        prev.close();
    }
    if automatic {
        let at = crate::clock::now_ms();
        tokio::spawn(ticks(opened.clone(), trigger, at.saturating_add(delay)));
        if let Some(pressure) = pressure {
            tokio::spawn(pressure_checks(
                opened,
                pressure,
                at.saturating_add(PRESSURE_CHECK_MS),
            ));
        }
    }
    Reply::json(&())
}

async fn wait_for_run(port: &Port<Value>, due: u64) -> bool {
    let delay = due.saturating_sub(crate::clock::now_ms());
    tokio::select! {
        biased;
        _ = port.until_closed() => false,
        _ = crate::clock::sleep(Duration::from_millis(delay)), if delay > 0 => true,
        _ = std::future::ready(()), if delay == 0 => true,
    }
}

/// The daily interval counts from the end even on failure.
async fn ticks(port: Arc<Port<Value>>, mut trigger: &'static str, mut due: u64) {
    while wait_for_run(&port, due).await {
        let _ = port
            .ask::<Value, _>("run", &json!({"trigger":trigger}))
            .await;
        trigger = "daily";
        due = crate::clock::now_ms().saturating_add(DAILY_MS);
    }
}

/// Check the volumes here. Only an actual pressure run needs the host's live claims.
async fn pressure_checks(port: Arc<Port<Value>>, pressure: Pressure, mut due: u64) {
    while wait_for_run(&port, due).await {
        if can_check_pressure(&port.state(), crate::clock::now_ms())
            && let Ok(Some(free)) = volume_free_bytes(pressure.folders.clone()).await
            && free < pressure.below_bytes
            && can_check_pressure(&port.state(), crate::clock::now_ms())
        {
            port.tell("run", &json!({"trigger":"pressure","freeBytes":free}));
        }
        due = crate::clock::now_ms().saturating_add(PRESSURE_CHECK_MS);
    }
}

pub fn care_port() -> Result<Arc<Port<Value>>, Fault> {
    CARE_PORT
        .relock()
        .clone()
        .filter(|p| !p.is_closed())
        .ok_or_else(|| {
            Fault::new(
                "disk_care_unavailable",
                "Disk care service is not connected",
            )
        })
}

/// The window reads the state pushed at startup and at each run edge without a callback.
pub fn ipc_get_state(_ctx: IpcContext, _args: Vec<Value>) -> Handled {
    Box::pin(async move { Ok(Some(care_port()?.state().as_ref().clone())) })
}

pub fn ipc_run(_ctx: IpcContext, _args: Vec<Value>) -> Handled {
    Box::pin(async move {
        Ok(Some(
            care_port()?.ask("run", &json!({"trigger":"user"})).await?,
        ))
    })
}

#[cfg(test)]
mod ipc_tests {
    use super::*;
    use crate::ipc::Caller;
    use crate::ports::apply_answer;
    use crate::server::Events;

    fn ctx() -> IpcContext {
        IpcContext {
            caller: Caller {
                key: "w1".into(),
                window: Some(1),
                conn_id: None,
                device_id: None,
                schedule_reservation_id: None,
                native_window: None,
            },
            user_data: None,
        }
    }

    #[test]
    fn schedules_first_run_at_launch_or_a_day_after_a_recent_run() {
        let now = DAILY_MS;
        assert_eq!(first_run(None, now), ("launch", FIRST_DELAY_MS));
        assert_eq!(
            first_run(Some(now - LAUNCH_THROTTLE_MS), now),
            ("launch", FIRST_DELAY_MS)
        );
        assert_eq!(first_run(Some(now - 1), now), ("daily", DAILY_MS - 1));
    }

    #[test]
    fn pressure_skips_running_and_recent_sweeps() {
        let now = DAILY_MS;
        assert!(!can_check_pressure(&json!({"running":true}), now));
        assert!(can_check_pressure(&json!({"running":false}), now));
        let state = json!({"lastRun":{"endedAt":now}});
        assert!(!can_check_pressure(&state, now + PRESSURE_RERUN_MS - 1));
        assert!(can_check_pressure(&state, now + PRESSURE_RERUN_MS));
    }

    #[tokio::test]
    async fn ipc_disk_care_reads_pushed_state_and_forwards_only_run() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        if let Some(prev) = CARE_PORT.lock().unwrap().take() {
            prev.close();
        }
        let fault = ipc_get_state(ctx(), vec![]).await.err().unwrap();
        assert_eq!(fault.code, "disk_care_unavailable");

        let (events, _tx, mut frames) = Events::capture();
        let port = Port::open(&events, 91_001, Value::Null).unwrap();
        *CARE_PORT.lock().unwrap() = Some(Arc::clone(&port));

        crate::ports::apply_state(&port, 1, r#"{"running":false}"#).unwrap();
        assert_eq!(
            ipc_get_state(ctx(), vec![]).await.unwrap(),
            Some(json!({"running":false}))
        );
        assert!(frames.try_recv().is_err());

        let run = tokio::spawn(ipc_run(ctx(), vec![]));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "run");
        assert_eq!(parsed["data"]["args"], json!({"trigger":"user"}));
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"freedBytes":123}"#),
        );
        assert_eq!(
            run.await.unwrap().unwrap(),
            Some(json!({"freedBytes": 123}))
        );

        if let Some(prev) = CARE_PORT.lock().unwrap().take() {
            prev.close();
        }
    }
}
