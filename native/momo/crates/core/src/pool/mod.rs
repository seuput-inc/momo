//! The sidecar pool (was `src/main/sidecar-pool.ts`'s rules and state; units 9d and 9e): a hub instance of kind `pool`.
//!
//! The core is the one writer of what the pool knows: which tabs there are, what each window shows of them, who owns
//! which session file, which request came from which tab, each tab's run and its facts. Main's `SidecarPool` is the
//! client with the same public methods. Local entries also hold their cwd and native lane inbox. Main supplies the
//! sidecar factory and mirrors, windows, hosted views of paired devices and full-channel forwarders with their slimmers.
//!
//! Protocol (`src/main/sidecar-pool.ts` is the other end):
//! - Calls: one method per public method of the pool, plus `feed`, which carries each sidecar event in the order the
//!   sidecar emitted it. Every call carries main's clock (`now`) and whether main's layout hook is installed (`wt`).
//! - Items the core pushes (their effects need nothing back): `send` (a window send, by `IPC_EVENTS` key), `wireFull`
//!   and `unwireFull`, `listenClosed`, `command` (a command to a sidecar whose answer nobody reads), `emitView`,
//!   `log` (a runtime-log line, `settle_watch.rs`), `modelWaitLocal` (`model_wait.rs`),
//!   `turnStop`, `immediate` (a tick run by main's event loop)
//!   and `settle` (the end of a method that was `async`).
//! - Questions the core asks (the collaborator answers at once, `ask`): `blocked`, `spawn`, `acquired`,
//!   `facts`, `window`, `start`, `restart`, `sleep`, `adoptCwd`, `sideChannel`, `endViews`, `dispose`, `disposeSidecars`,
//!   `announce`, `restartFacts`, `selfDevice`, the hooks `onRunningChange`,
//!   `onSessionFilesChanged` and `onWindowTabsChanged`; and, for what main answers with a promise (`ask_later`):
//!   `rpc`, `sideChannelLater` and `exiting`.

mod active;
pub(crate) use active::{
    check_project_folder, file_peer_cwd, ipc_peer_cwd, ipc_project_target, ipc_session_cwd,
    ipc_status,
};
mod api;
pub(crate) mod attachments;
#[cfg(test)]
pub(crate) use attachments::test_folders;
mod bot_usage;
pub(crate) use bot_usage::bot_usage;
pub(crate) mod checkout;
mod claims;
mod close_tab;
pub(crate) use checkout::{create_agent, create_for_peer};
static LABELS: std::sync::LazyLock<Value> = std::sync::LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../tauri-shell/src/native_labels.json"))
        .expect("native labels")
});
mod bot_model;
mod desktop_checkout;
mod desktop_control;
#[cfg(test)]
pub(crate) use desktop_control::test_invoke;
pub(crate) use desktop_control::{
    cleanup_catalog, discard_item_tree, worker_worktree, worktree_on,
};
mod desktop_events;
mod desktop_gui;
mod desktop_watch;
pub(crate) use desktop_watch::close_finished_tabs;
mod desktop_worktree;
pub(crate) mod peer;
pub(crate) use desktop_gui::repository::{
    merged::{retry as retry_merged_builds, watch as watch_merged},
    retired::{sweep_temps, sweep_worktrees},
    rules::run as run_cleanup_rules,
    sweep_artifacts,
};
mod desktop_launch;
mod desktop_paired;
pub(crate) use desktop_paired::connect_restored_tabs;
mod desktop_resume;
pub(crate) use desktop_resume::retry_delays_ms;
mod desktop_slot;
pub(crate) use close_tab::{Only, TabClose, ipc_close_tab};
pub mod drain;
mod lane;
pub(crate) use lane::{ipc_restart, open_local_lane};
mod turn;
mod turn_media;
mod turn_uploads;
#[cfg(test)]
use turn::reserve_turn;
pub(crate) use turn::{
    PageTarget, TurnTicket, mode_command_done, page_service, page_state, page_target,
    shared_command,
};
mod later;
pub(crate) use later::rename_peer;
pub mod layout;
mod listen;
mod mcp_live;
mod model_catalog;
mod model_wait;
mod omap;
mod page;
mod persist;
mod question_log;
mod removing;
pub(crate) mod rotation;
mod routes;
pub mod rules;
mod run;
mod selection;
mod session_prefs;
use api::sign_in_busy;
pub(crate) use api::{begin_sign_in, credentials_changed, end_sign_in, sign_in_error};
pub(crate) use selection::{paired_worker_backend, set_selection};
mod settle_watch;
mod split;
mod state;
#[cfg(test)]
mod tests;
mod windows;
mod windows_lifecycle;
mod worker_setup;
pub(crate) use windows::{
    PageTab, attach_catalog, attach_hosted, listing_facts, open_bot, reopen_held_file,
    spawn_page_tab,
};
pub(crate) use windows_lifecycle::session_action;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use serde_json::value::RawValue;
use serde_json::{Value, json};

pub(crate) use crate::hub::spawn;
use crate::hub::{Kind, Out, Outcome};
use crate::server::Fault;
use state::{Ctx, LevelKey, P, Pool, R};
use windows::FileEditGuard;

pub(crate) use momo_agentctl::close_turn::{AutoCloseTurn, HostCloseTurn};

pub const KIND: Kind = Kind {
    name: "pool",
    open,
    call,
    close,
};

thread_local! {
    static POOLS: RefCell<HashMap<u64, Ctx>> = RefCell::default();
}

/// The local work facts used by the update scheduler. Hosted-device work comes from its owner.
pub(crate) fn app_update_work() -> (bool, bool, bool) {
    POOLS.with(|pools| {
        let mut busy = false;
        let mut asking = false;
        let mut compacting = false;
        for ctx in pools.borrow().values() {
            ctx.with(|pool| {
                for entry in pool.entries.iter().filter(|e| !e.hosted_view) {
                    busy |= entry.busy() || entry.tracking.run.running;
                    asking |= pool
                        .request_owners
                        .values()
                        .any(|owner| *owner == entry.seq);
                    compacting |= entry.tracking.run.compacting == Some(true);
                }
            });
        }
        (busy || asking, asking, compacting)
    })
}

/// `pool.quitRisk` on the shell's `client: "shell"` connection (`tauri-shell/src/native_sink.rs`, the resource-change
/// restart dialog): what a quit right now would cost, as main's `quitRisk()` (`app-quit.ts`) reads it from
/// `tabInventory` through `rules::assess_quit_risk`. Read on the hub thread, where the pools live.
pub fn register(registry: &mut crate::server::Registry) {
    #[derive(serde::Deserialize)]
    struct WindowCwds {
        windows: Vec<i64>,
    }
    registry.add("pool.windowCwds", |call| {
        let cwds = call.params::<WindowCwds>().map(|p| window_cwds(p.windows));
        Box::pin(async move { crate::server::Reply::json(&cwds?.await?) })
    });
    registry.add("pool.mcpChanged", |call| {
        Box::pin(async move {
            let change: Value = call.params()?;
            mcp_changed(None, change).await?;
            crate::server::Reply::json(&Value::Null)
        })
    });
    registry.add("pool.accountRotation", |call| {
        Box::pin(async move {
            let params: Value = call.params()?;
            crate::server::Reply::json(&rotation::account_rotation(None, params).await?)
        })
    });
    registry.add("pool.quitRisk", |_| {
        let (tx, rx) = tokio::sync::oneshot::channel();
        crate::hub::post(move || {
            let _ = tx.send(quit_risk());
        });
        Box::pin(async move {
            let risk = rx
                .await
                .map_err(|_| Fault::new("internal", "The hub thread ended before answering"))?;
            crate::server::Reply::json(&risk)
        })
    });
}

/// No inventory while main is reopening its pool. Its quit guard can recover the pool in that case.
pub(crate) async fn desktop_working() -> R<Option<bool>> {
    on_pool(None, |ctx| {
        Box::pin(async move { ctx.map(|_| quit_risk().working_tabs > 0) })
    })
    .await
}

pub(crate) async fn desktop_quit_check(resumes: bool) -> R<Value> {
    on_pool(None, move |_| {
        Box::pin(async move {
            let risk = quit_risk();
            json!({"risk":risk,"confirm":rules::quit_confirmation(risk, resumes, None)})
        })
    })
    .await
}

/// Only this launch's owned local worktrees are candidates. A layout's binding alone
/// has no creation root or base commit and cannot confer removal authority.
fn owned_tree(entry: &state::Entry) -> Option<&Value> {
    let tree = entry.worktree.as_ref()?;
    (entry.owns_worktree
        && !entry.hosted_view
        && entry.device.is_none()
        && tree["lifecycle"] == true
        && tree["path"].as_str() == entry.cwd.as_deref()
        && ["path", "branch", "sourceCwd", "root", "baseCommit"]
            .iter()
            .all(|key| tree[*key].as_str().is_some_and(|v| !v.is_empty())))
    .then_some(tree)
}

#[test]
fn only_a_live_owned_worktree_with_its_creation_identity_can_be_finalized() {
    let mut entry = state::Entry::new(1, "t".into(), 2, "agent".into(), "ready".into());
    let mut tree = json!({
        "lifecycle":true, "branch":"wt/1","path":"/worktrees/one", "baseCwd":"/source",
    });
    entry.cwd = Some("/worktrees/one".into());
    entry.worktree = Some(tree.clone());
    entry.owns_worktree = true;
    assert!(
        owned_tree(&entry).is_none(),
        "a binding cannot authorize a removal"
    );
    tree["sourceCwd"] = json!("/source");
    tree["root"] = json!("/worktrees");
    tree["baseCommit"] = json!("abc");
    entry.worktree = Some(tree.clone());
    assert_eq!(owned_tree(&entry), Some(&tree));
    entry.owns_worktree = false;
    assert!(owned_tree(&entry).is_none());
    entry.owns_worktree = true;
    entry.device = Some("host".into());
    assert!(owned_tree(&entry).is_none());
    entry.device = None;
    entry.hosted_view = true;
    assert!(owned_tree(&entry).is_none());
    entry.hosted_view = false;
    entry.cwd = Some("/another".into());
    assert!(owned_tree(&entry).is_none());
}

/// Windows installer quits go straight to teardown. Other committed quits can
/// abort a worktree lane even earlier, during finalization.
pub(crate) async fn freeze_desktop(events: &crate::server::Events) -> R<()> {
    let events = events.clone();
    on_pool(Some(DESKTOP), move |ctx| {
        Box::pin(async move {
            if let Some(ctx) = ctx {
                ctx.begin_quit(&events);
            }
        })
    })
    .await
}

/// Ordinary quit, before closing windows. Serializing the plans also keeps two removals
/// from the same checkout from racing. An update quit never requests this step.
pub(crate) async fn finalize_worktrees(call: crate::server::Call) -> R<()> {
    on_pool(None, move |ctx| {
        Box::pin(async move {
            let Some(ctx) = ctx else { return };
            let marked = desktop_resume::marked_tabs();
            let tabs: Vec<_> = ctx.with(|pool| {
                pool.entries
                    .iter()
                    .filter_map(|entry| {
                        let tree = owned_tree(entry)?;
                        if Pool::is_worker(entry) && marked.contains(&entry.tab_id) {
                            return None;
                        }
                        Some((entry.tab_id.clone(), entry.win_id, entry.seq, tree.clone()))
                    })
                    .collect()
            });
            for (tab, win, seq, tree) in tabs {
                if call.scope.cancelled() || !ctx.out.open() {
                    break;
                }
                if let Err(error) = finalize_tree(&call, &ctx, &tab, win, seq, &tree).await {
                    crate::pages::send(
                        &[win],
                        "worktree-lifecycle:notice",
                        &json!({
                            "kind":"remove-failed","path":tree["path"],"message":error.message,
                        }),
                    );
                }
            }
        })
    })
    .await
}

async fn finalize_tree(
    call: &crate::server::Call,
    ctx: &Ctx,
    tab: &str,
    win: i64,
    seq: u64,
    tree: &Value,
) -> R<()> {
    use crate::git::{project::default_git_runner, run::Git, worktree};
    use std::time::Duration;
    let lane = ctx.with(|pool| {
        let entry = pool
            .entry(tab)
            .filter(|e| e.seq == seq && owned_tree(e) == Some(tree))?;
        Some((
            entry.local_lane.clone()?,
            entry.page.lane.clone()?,
            pool.stop_log.clone(),
        ))
    });
    let Some((lane, id, log)) = lane else {
        return Ok(());
    };
    let current = || {
        !call.scope.cancelled()
            && ctx.out.open()
            && ctx.with(|pool| {
                pool.entry(tab).is_some_and(|e| {
                    e.seq == seq
                        && e.win_id == win
                        && e.page.lane.as_ref() == Some(&id)
                        && owned_tree(e) == Some(tree)
                })
            })
    };
    let abort = json!({"type":"abort"});
    if let Some(log) = log {
        let _ = log
            .record(json!({"command":"abort","tab":tab,"by":"quit","surface":"worktree-finalize"}));
    }
    if let Some(command) = crate::sidecar::LocalCommand::page_abort(&abort) {
        let _ = lane.command(command, Duration::from_secs(3)).await;
    }
    let settings = crate::sidecar::worktree_lifecycle_settings(&id)
        .await
        .unwrap_or_default();
    let policy = settings["onExit"]
        .as_str()
        .or_else(|| tree["onExit"].as_str());
    let Some(policy @ ("ask" | "remove")) = policy else {
        return Ok(());
    };
    if !current() {
        return Ok(());
    }
    let git = Git::new(
        default_git_runner()
            .await
            .ok_or_else(|| Fault::new("git", "git is unavailable"))?,
        call.scope.clone(),
    );
    let lifecycle = serde_json::from_value(tree.clone()).map_err(Fault::invalid_params)?;
    let snapshot = || async {
        let policy = if policy == "ask" {
            worktree::ExitPolicy::Ask
        } else {
            worktree::ExitPolicy::Remove
        };
        let result = worktree::snapshot(&git, &lifecycle, policy).await?;
        serde_json::to_value(result).map_err(Fault::internal)
    };
    let plan = snapshot().await?;
    if !current() {
        return Ok(());
    }
    let approved = match plan["action"].as_str() {
        Some("remove") => Value::Null,
        Some("prompt") if ctx.with(|pool| pool.windows.contains_key(&win)) => {
            // Use the window-scoped prompt book, including cancellation and withdrawal on close.
            let mut prompts = crate::server::Registry::default();
            crate::worktree_prompts::register(&mut prompts);
            let ask = prompts.get("worktree.promptAsk").expect("worktree prompt");
            let mut prompt = plan["state"].clone();
            prompt["kind"] = json!("exit");
            prompt["path"] = tree["path"].clone();
            prompt["branch"] = tree["branch"].clone();
            let answer = ask(crate::server::Call {
                params: serde_json::value::to_raw_value(&json!({"win":win,"prompt":prompt}))
                    .map_err(Fault::internal)?,
                scope: call.scope.clone(),
                events: call.events.clone(),
                bin: None,
            })
            .await?;
            if answer.result.get() != "true" {
                return Ok(());
            }
            plan["work"].clone()
        }
        _ => return Ok(()),
    };
    if !current() {
        return Ok(());
    }
    if !tokio::time::timeout(Duration::from_secs(10), lane.shutdown_confirmed(&id))
        .await
        .unwrap_or(false)
    {
        crate::pages::send(
            &[win],
            "worktree-lifecycle:notice",
            &json!({"kind":"kept-running","path":tree["path"]}),
        );
        return Ok(());
    }
    if !current() {
        return Ok(());
    }
    ctx.release(tab).await?;
    if remove_exited_tree(ctx, &git, tree, &plan, approved).await? {
        return Ok(());
    }
    crate::pages::send(
        &[win],
        "worktree-lifecycle:notice",
        &json!({"kind":"kept-changed","path":tree["path"]}),
    );
    Ok(())
}

/// Removes the worktree of a session that has exited, as `plan` (its snapshot) decided. False when it changed since.
/// Under the repository's lock and the claim on the folder: a tab still in there keeps it, and none opens meanwhile.
async fn remove_exited_tree(
    ctx: &Ctx,
    git: &crate::git::run::Git,
    tree: &Value,
    plan: &Value,
    approved: Value,
) -> R<bool> {
    use crate::git::{read, worktree};
    let lifecycle: worktree::Lifecycle =
        serde_json::from_value(tree.clone()).map_err(Fault::invalid_params)?;
    let path = tree["path"].as_str().expect("owned path");
    let source = tree["sourceCwd"].as_str().expect("owned source");
    // A source folder that is gone is for the checks below to answer, as before there was a lock.
    let primary = read::primary_root(git, source).await;
    let _lock = checkout::lock(primary.as_deref().unwrap_or(source)).await;
    let _claim = match momo_base::fs::disk::real(path).await {
        Some(real) => Some(desktop_gui::repository::claim_folder(ctx, &real).await?),
        // It has vanished: git's list is all there is to clean up.
        None => None,
    };
    let now = worktree::snapshot(git, &lifecycle, worktree::ExitPolicy::Remove).await?;
    let now = serde_json::to_value(now).map_err(Fault::internal)?;
    if now["present"] == true && now["fingerprint"] != plan["fingerprint"] {
        return Ok(false);
    }
    let pin = serde_json::from_value(json!({"expect":plan["expect"],"approved":approved}))
        .map_err(Fault::internal)?;
    let removal = serde_json::to_value(worktree::session_removal(git, &lifecycle).await?)
        .map_err(Fault::internal)?;
    worktree::session_remove(
        git,
        removal["primary"]
            .as_str()
            .ok_or_else(|| Fault::internal("missing primary checkout"))?,
        path,
        tree["branch"].as_str().expect("owned branch"),
        tree["baseCommit"].as_str().expect("owned commit"),
        removal["target"].as_str(),
        now["state"]["moved"] != false,
        pin,
    )
    .await?;
    Ok(true)
}

/// The shell supplies its live page ids in window creation order. Queue the snapshot as the frame arrives, before
/// the server schedules the wait, so a following close cannot overtake the read on the hub.
pub(crate) fn window_cwds(
    windows: Vec<i64>,
) -> impl Future<Output = Result<Vec<Option<String>>, Fault>> + Send {
    let (tx, rx) = tokio::sync::oneshot::channel();
    crate::hub::post(move || {
        let cwds = main_pool()
            .map(|ctx| windows.into_iter().map(|win| ctx.window_cwd(win)).collect())
            .ok_or_else(|| Fault::new("no_instance", "The desktop pool is not open"));
        let _ = tx.send(cwds);
    });
    async move {
        rx.await
            .map_err(|_| Fault::new("internal", "The hub thread ended before answering"))?
    }
}

/// `pool.mcpChanged` `{names, all?}` (main's local MCP handlers, once a change succeeded): every live session of this
/// computer follows it (`mcp_live.rs`), on main's pool (`id`: a test's). No pool yet: nothing to follow.
pub(crate) async fn mcp_changed(id: Option<u64>, change: Value) -> Result<(), Fault> {
    on_pool(id, move |ctx| {
        Box::pin(async move {
            match ctx {
                Some(ctx) => ctx.mcp_changed(&change).await,
                None => Ok(()),
            }
        })
    })
    .await?
}

/// Every pool's `tabInventory` rows (hosted views left out, as `tab_inventory` leaves them), assessed.
fn quit_risk() -> rules::QuitRisk {
    let mut facts = Vec::new();
    POOLS.with(|pools| {
        for ctx in pools.borrow().values() {
            ctx.with(|pool| {
                facts.extend(
                    pool.entries
                        .iter()
                        .filter(|entry| !entry.hosted_view)
                        .map(|entry| (entry.win_id, entry.busy())),
                );
            });
        }
    });
    rules::assess_quit_risk(facts)
}

fn open(id: u64, opts: &RawValue, out: Out) -> Result<(), Fault> {
    let opts: Value = serde_json::from_str(opts.get()).unwrap_or(Value::Null);
    let pool = Pool {
        epoch: id,
        stop_log: serde_json::from_value(opts["stopLog"].clone()).ok(),
        // Seed the windows before publishing a replacement pool: the shell can read them before the tabs are reseeded.
        windows: opts["windowCwds"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(id, cwd)| {
                Some((
                    id.parse().ok()?,
                    state::Window {
                        cwd: Some(cwd.as_str()?.to_owned()),
                        ..Default::default()
                    },
                ))
            })
            .collect(),
        layout_version: opts["layoutVersion"].as_i64().unwrap_or(1),
        max_former_tab_ids: opts["maxFormerTabIds"]
            .as_u64()
            .and_then(|max| usize::try_from(max).ok())
            .unwrap_or(8),
        stop_wait_ms: opts["stopSessionWaitMs"].as_u64().unwrap_or(60_000),
        settle_watch_ms: opts["settleDiagnosticMs"]
            .as_u64()
            .unwrap_or(settle_watch::SETTLE_DIAGNOSTIC_MS),
        model_wait: model_wait::ModelWait::new(
            opts["modelWaitTogetherMs"]
                .as_u64()
                .unwrap_or(model_wait::MODEL_WAIT_TOGETHER_MS),
        ),
        accounts_override: opts["accountsDir"]
            .as_str()
            .map(std::path::Path::new)
            .map(crate::accounts::registry_for_dir),
        #[cfg(test)]
        test_tab_ids: (opts["testTabIds"] == true).then_some(0),
        ..Pool::default()
    };
    let ctx = Ctx {
        out,
        pool: Rc::new(RefCell::new(pool)),
        channels: Rc::new(serde_json::from_value(opts["channels"].clone()).unwrap_or_default()),
        frames: Rc::new(serde_json::from_value(opts["frames"].clone()).unwrap_or_default()),
    };
    POOLS.with(|pools| pools.borrow_mut().insert(id, ctx));
    Ok(())
}

/// Pool instance `id`, on the hub thread.
fn ctx_of(id: u64) -> Option<Ctx> {
    POOLS.with(|pools| pools.borrow().get(&id).cloned())
}

pub(crate) use page::{flush_lane, lane_ended, lane_event, route, routed};
pub(crate) use peer::away::waits_for_device;

/// A device's tab whose omp runs on a paired host feeds its pool from the core itself (R-D,
/// `remote/devices/tabs.rs`), on the hub thread, each event after the last one's rules ran.
pub(crate) async fn feed_remote(
    pool: u64,
    tab: &str,
    event: &str,
    payload: &Value,
    from_link: bool,
) {
    let Some(ctx) = ctx_of(pool) else {
        return;
    };
    if pool == DESKTOP {
        match event {
            "workerReport" => return peer::receive_report(&ctx, tab, payload),
            "hostToolCall" => return peer::away::receive(&ctx, tab, payload),
            "hostReplyDelivered" => {
                if let Some(id) = payload.as_str()
                    && let Ok(rt) = crate::agentctl::runtime::runtime_of(desktop_control::PORT)
                {
                    rt.acknowledge(id);
                }
                return;
            }
            _ => {}
        }
    }
    if let Err(fault) = ctx.feed(tab, event, payload, from_link).await {
        eprintln!(
            "momo-core: pool {pool} did not take {event} of remote tab {tab}: {} {}",
            fault.code, fault.message
        );
    }
}

/// [`feed_remote`] as `momo-remote`'s hook (`server::registry`).
pub(crate) fn feed_remote_hook<'a>(
    pool: u64,
    tab: &'a str,
    event: &'a str,
    payload: &'a Value,
    from_link: bool,
) -> std::pin::Pin<Box<dyn Future<Output = ()> + 'a>> {
    Box::pin(feed_remote(pool, tab, event, payload, from_link))
}

/// Whether main reads the tab's whole stream (a paired device views it, or main asked for it); a tab the pool does not
/// hold has main for its only reader.
pub(crate) fn main_reads_whole(pool: u64, tab: &str) -> bool {
    ctx_of(pool)
        .and_then(|ctx| ctx.with(|pool| pool.entry(tab).map(page::main_reads_whole)))
        .unwrap_or(true)
}

/// On reconnect, the remote client asks on the hub thread so it sees the current pool, including
/// deferred tabs which will not otherwise contact the host. Before the pool opens the list is empty.
pub(crate) fn device_session_files(device: &str) -> Value {
    main_pool().map_or_else(|| json!([]), |ctx| ctx.device_session_files(device))
}

#[test]
fn reconnect_reads_only_the_current_pools_own_sessions_on_that_host() {
    let opts = serde_json::value::to_raw_value(&json!({})).unwrap();
    assert_eq!(device_session_files("one"), json!([]));
    open(1, &opts, Out::of(1)).unwrap();
    ctx_of(1).unwrap().seed(&[
        json!({"tab":"a","win":1,"device":"one","sessionFile":"/s/asleep.jsonl"}),
        json!({"tab":"b","win":2,"device":"two","sessionFile":"/s/other.jsonl"}),
        json!({"tab":"c","win":1,"device":"one","hosted":true,"sessionFile":"/s/hosted.jsonl"}),
        json!({"tab":"d","win":2,"device":"one","status":"ready","sessionFile":"/s/live.jsonl"}),
        json!({"tab":"e","win":2,"device":"one"}),
    ]);
    assert_eq!(
        device_session_files("one"),
        json!(["/s/asleep.jsonl", "/s/live.jsonl"])
    );
    open(2, &opts, Out::of(2)).unwrap();
    assert_eq!(device_session_files("one"), json!([]));
    close(1);
    close(2);
}

fn close(id: u64) {
    if id == DESKTOP {
        peer::reset();
    }
    if let Some(ctx) = POOLS.with(|pools| pools.borrow_mut().remove(&id)) {
        // A close waiting for a remote handle holds this pool alive; wake it when its hub is gone.
        ctx.with(|pool| {
            for entry in pool.entries.iter_mut().chain(&mut pool.detached) {
                if id == DESKTOP
                    && let Some(handle) = entry.remote_handle.as_ref().and_then(|s| *s.borrow())
                {
                    crate::remote::devices::tabs::dispose_handle(
                        handle,
                        desktop_paired::keep_on_host(pool.quitting, true),
                    );
                }
                entry.remote_handle = None;
                entry.starting = None;
            }
        });
    }
}

/// The pool main's `SidecarPool` opened (one per main; the latest when a test opened several), on the hub thread.
fn main_pool() -> Option<Ctx> {
    POOLS.with(|pools| {
        pools
            .borrow()
            .iter()
            .max_by_key(|(id, _)| **id)
            .map(|(_, ctx)| ctx.clone())
    })
}

/// Runs `work` on the hub thread against pool `id` (main's when `None`; `None` while there is none) and hands its
/// answer back. The work runs to its end whatever becomes of the caller: what it changes is never cut halfway.
async fn on_pool<T: Send + 'static>(
    id: Option<u64>,
    work: impl FnOnce(Option<Ctx>) -> std::pin::Pin<Box<dyn Future<Output = T>>> + Send + 'static,
) -> Result<T, Fault> {
    #[cfg(test)]
    let id = id.or_else(|| tests::IPC_POOL.try_with(|id| *id).ok());
    on_pool_for(id, false, work).await
}

/// The IPC lane and the hub must both drop a polled checkout read when its caller goes.
pub(crate) fn repository_poll(command: &Value) -> bool {
    command["type"]
        .as_str()
        .is_some_and(desktop_gui::ends_with_caller)
}

/// `on_pool`, the work dropped on the hub thread once its caller went when `with_caller`: a read nobody waits for any
/// more (a page that moved on) lets go of what it holds there, a polled git's slot and the git itself
/// (`desktop_gui::repository`). Only for work that changes nothing.
async fn on_pool_for<T: Send + 'static>(
    id: Option<u64>,
    with_caller: bool,
    work: impl FnOnce(Option<Ctx>) -> std::pin::Pin<Box<dyn Future<Output = T>>> + Send + 'static,
) -> Result<T, Fault> {
    let (mut tx, rx) = tokio::sync::oneshot::channel();
    crate::hub::post(move || {
        let task = work(id.map_or_else(main_pool, ctx_of));
        crate::hub::spawn(async move {
            if !with_caller {
                let _ = tx.send(task.await);
                return;
            }
            tokio::select! {
                answer = task => {
                    let _ = tx.send(answer);
                }
                () = tx.closed() => {}
            }
        });
    });
    rx.await
        .map_err(|_| Fault::new("internal", "The hub thread ended before answering"))
}

/// Work held to its caller is dropped on the hub thread once the caller went, and what it holds there with it; other
/// work runs to its end whatever becomes of its caller.
#[cfg(test)]
#[tokio::test]
async fn work_held_to_its_caller_is_dropped_on_the_hub_once_the_caller_went() {
    use tokio::sync::oneshot;
    /// Says how the work ended: dropped halfway, or to its end.
    struct Ends(Option<oneshot::Sender<&'static str>>);
    impl Drop for Ends {
        fn drop(&mut self) {
            if let Some(ended) = self.0.take() {
                let _ = ended.send("dropped");
            }
        }
    }
    for with_caller in [true, false] {
        let (started, running) = oneshot::channel::<()>();
        let (release, released) = oneshot::channel::<()>();
        let (ended, how) = oneshot::channel();
        let call = on_pool_for(None, with_caller, move |_| {
            Box::pin(async move {
                let mut ends = Ends(Some(ended));
                let _ = started.send(());
                let _ = released.await;
                if let Some(ended) = ends.0.take() {
                    let _ = ended.send("finished");
                }
            })
        });
        let mut call = Box::pin(call);
        tokio::select! {
            _ = &mut call => panic!("answered before it was released"),
            started = running => started.unwrap(),
        }
        drop(call);
        if !with_caller {
            release.send(()).unwrap();
        }
        let how = tokio::time::timeout(std::time::Duration::from_secs(20), how)
            .await
            .expect("the work outlived its caller")
            .unwrap();
        assert_eq!(
            how,
            if with_caller { "dropped" } else { "finished" },
            "with_caller {with_caller}"
        );
    }
}

/// Reserved in a shell-owned process. Hosted launches continue to supply their own hub ids.
pub(crate) const DESKTOP: u64 = 0;

pub(crate) fn sessions_changed() {
    if let Some(ctx) = ctx_of(DESKTOP) {
        let windows = ctx.with(|p| p.windows.keys().copied().collect::<Vec<_>>());
        crate::pages::send(&windows, "sessions:changed", &json!({}));
    }
}

pub(super) struct Desktop {
    lane_runtime: tokio::runtime::Handle,
    slot: desktop_slot::Host,
    removing: removing::Fences,
    events: crate::server::Events,
    inputs: Value,
    bridge: std::path::PathBuf,
    profile: std::path::PathBuf,
    /// Only windows whose first tab was attached and whose WebView accepted the URL.
    published: Vec<i64>,
    saving: bool,
    next: HashMap<String, u64>,
    paired: desktop_paired::Paired,
}

#[test]
fn a_desktop_lane_answers_turn_admission_while_the_hub_is_busy() {
    use tokio::runtime::Builder;

    let server = Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .unwrap();
    let hub = Builder::new_current_thread().build().unwrap();
    let _server = server.enter();
    let (profile, ctx) = desktop_resume::test_desktop();
    ctx.with(|pool| {
        pool.windows.entry(6).or_default();
        pool.desktop.as_mut().unwrap().inputs = json!({"prefs":profile.path().join("prefs.json")});
    });
    let tab = "desktop-turn-admission";
    {
        let _hub = hub.enter();
        ctx.desktop_lane(&json!({"tab":tab,"win":6,"cwd":profile.path(),"fresh":true}))
            .unwrap();
    }
    // Only drive the server. An asleep lane must still answer TurnTarget without
    // waiting for the hub to finish another tab's work or starting a child.
    let lane = crate::sidecar::local_lane(tab).unwrap();
    server.block_on(async {
        let result = tokio::time::timeout(std::time::Duration::from_secs(30), lane.turn_target())
            .await
            .expect("the desktop lane was stranded on the hub");
        assert_eq!(result.err().unwrap().code, "sidecar_not_connected");
        lane.dispose(tab, 2, 0, false);
        tokio::task::yield_now().await;
    });
}

/// Called under the pool borrow. A folder move reserves its own restart after
/// rebinding the tab. Other requests first check the folder claim in desktop_ask.
fn reserve_start(pool: &mut Pool, tab: &str) -> R<u64> {
    let desktop = pool.desktop.as_mut().ok_or_else(no_desktop)?;
    let seq = desktop
        .next
        .get_mut(tab)
        .ok_or_else(|| Fault::new("tab_closed", "No local lane"))?;
    let value = *seq;
    *seq += 1;
    if let Some(entry) = pool.entry_mut(tab) {
        entry.status = "starting".into();
        entry.local_status = Some(json!({"status":"starting"}));
    }
    Ok(value)
}

pub(crate) fn desktop_ask(id: u64, q: &str, item: Value) -> crate::hub::LocalFuture<R<Value>> {
    let q = q.to_owned();
    Box::pin(async move {
        if q == "ompResolution" {
            return desktop_launch::resolve(item["fresh"] == true).await;
        }
        let ctx = ctx_of(id).ok_or_else(no_desktop)?;
        let tab = item["tab"].as_str().unwrap_or_default();
        if matches!(
            q.as_str(),
            "rpc" | "start" | "restart" | "dispose" | "adoptCwd"
        ) && ctx.with(|pool| pool.entry_any(tab).is_some_and(|e| e.device.is_some()))
        {
            return desktop_paired::ask(&ctx, tab, &q, &item).await;
        }
        if matches!(
            q.as_str(),
            "onWindowTabsChanged" | "onRunningChange" | "announce" | "onSessionFilesChanged"
        ) {
            crate::hub::desktop::sessions_changed();
        }
        match q.as_str() {
            "window" => {
                let win = item["win"].as_i64().unwrap_or_default();
                // Also while Mobile web is not serving yet: its tabs come back at launch.
                let web = crate::web::router::window_of(win).is_some();
                if win != peer::HOST && !web && item["view"] == true {
                    return crate::ipc::shell_request("win.facts", &item).await;
                }
                Ok(json!({"web":web,"destroyed":!ctx.with(|pool|pool.windows.contains_key(&win))}))
            }
            "blocked" => Ok(json!(ctx.with(|pool| {
                item["sessionPath"].as_str().is_some_and(|path| !path.is_empty()
                    && pool.find_owner(item["device"].as_str(),path).is_some())
            }))),
            "spawn" => ctx.desktop_lane(&item),
            "sideChannel" => {
                let (lane,spawn)=desktop_events::answer_target(&ctx,tab,&item["frame"])?;
                lane.side_channel(item["frame"].clone(),spawn).await?;
                Ok(Value::Null)
            }
            "restartFacts" => Ok(ctx.with(|pool| pool.entry(tab)
                .map(|e|json!({"status":e.status, "resuming":e.resuming}))
                .unwrap_or_default())),
            "rpc" => {
                let lane = ctx.with(|pool| pool.entry(tab)?.local_lane.clone()).ok_or_else(no_desktop)?;
                let command = crate::sidecar::LocalCommand::internal(item["command"].clone());
                lane.command(command, crate::sidecar::COMMAND_TIMEOUT).await.map(Option::unwrap_or_default)
            }
            "pageGui" if matches!(item["command"]["type"].as_str(), Some("get_desktop_slot"|"desktop_slot_stop"|"desktop_slot_retry"|"desktop_slot_kill"))=>desktop_slot::command(&ctx,&item["command"]).await,
            "pageGui" if matches!(item["command"]["type"].as_str(), Some("agent_control_review" | "agent_control_family_edits")) => {
                desktop_control::page(tab, &item["command"]).await
            }
            "facts" => Ok(ctx.with(|pool| {
                let mut rows = serde_json::Map::new();
                for tab in item["tabs"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                    if let Some(entry) = pool.entry_any(tab) {
                        if let Some(peer)=entry.remote_tab(){
                            rows.insert(tab.to_owned(),desktop_paired::facts(entry,&peer));
                            continue;
                        }
                        let folder = entry.cwd.clone().map(Value::from).or_else(|| pool.desktop.as_ref()?.paired.folder(tab));
                        let process = entry.page.lane.as_deref().and_then(page::stock_process);
                        rows.insert(tab.to_owned(),json!({"cwd":folder,"pid":process.map(|p|p.0),
                            "stockSpawn":process.map(|p|p.1),"sleep":process.is_some(),"processAlive":process.is_some(), "status":entry.status, "botChatId":entry.bot_chat_id,
                            "statusPayload":entry.local_status,"laneTab":entry.page.lane,
                            "rpc":entry.local_lane.is_some() && entry.status=="ready",
                            "controlPort":desktop_control::PORT}));
                    }
                }
                Value::Object(rows)
            })),
            "pageGui" => desktop_gui::page(&ctx,tab,&item).await,
            "start" | "restart" | "dispose" => ctx.with(|pool| {
                let lane = item["lane"].as_str().map(str::to_owned)
                    .or_else(||pool.entry_any(tab).and_then(|entry| entry.page.lane.clone()))
                    .unwrap_or_else(||tab.to_owned());
                if q == "dispose" {
                    let seq = pool.desktop.as_mut().ok_or_else(no_desktop)?.next.remove(tab);
                    return Ok(json!({"lane":lane,"seq":seq,"stdinGraceMs":2000,"quitting":pool.quitting}));
                }
                if let Some(cwd) = pool.entry(tab).and_then(|e| e.cwd.as_deref())
                    && pool.desktop.as_ref().is_some_and(|d| d.removing.moving_bot(cwd))
                {
                    return Err(Fault::new("bot_folder", "The bot folder is moving. Try again shortly."));
                }
                reserve_start(pool, tab).map(Value::from)
            }),
            "onWindowTabsChanged" => {
                if let Some(win) = item["win"].as_i64().filter(|w| *w < 0) {
                    crate::hub::desktop::save_web_layout(win, &item["layout"])?;
                } else {
                    ctx.save_desktop().await?;
                }
                Ok(Value::Null)
            }
            // The core already owns the entry, window listeners and session index. There is
            // no second sidecar mirror to register or release.
            "acquired" => Ok(json!(false)),
            "onRunningChange" => {
                crate::hub::desktop::work_running(ctx.any_in_flight(), peer::running_peers(&ctx));
                desktop_resume::sync(&ctx).await?;
                Ok(Value::Null)
            }
            "announce" => {
                let mut item = item;
                ctx.prepare_control_activity(&mut item["activity"]);
                desktop_control::push(id,&json!({"k":"announce","activity":item["activity"]}));
                let activity=&item["activity"];
                let key=activity["tabId"].as_str().unwrap_or_default();
                if matches!(activity["type"].as_str(), Some("busy"|"idle"|"ask"))
                    && let Some(tab)=ctx.with(|pool| {
                        let entry=pool.entry(key).filter(|e|e.device.is_none() && !e.hosted_view)?;
                        let root=entry.opened_by_session.as_ref().or_else(||pool.entry(entry.opened_by.as_deref()?)?.session_file.as_ref());
                        Some(json!({"sessionFile":entry.session_file,"cwd":entry.cwd,"title":entry.title.as_ref().and_then(|s|s.as_deref()).unwrap_or_default(),"root":root}))
                    }){
                    crate::hub::desktop::routine_activity(activity.clone(),tab).await;
                }
                Ok(Value::Null)
            }
            "onSessionFilesChanged" => {
                sessions_changed();
                Ok(Value::Null)
            }
            "quotaStopped" => Ok(json!(rotation::stopped_text(&ctx, &item["reset"]).await?)),
            "endViews" => { peer::ended(tab); Ok(Value::Null) }
            "selfDevice" => Ok(ctx.with(|p|p.desktop.as_ref().map(|d|d.paired.identity()).unwrap_or_default())),
            _ => Err(Fault::new("unsupported", format!("No desktop owner for {q}"))),
        }
    })
}

fn no_desktop() -> Fault {
    Fault::new("no_instance", "The native desktop pool is not open")
}

fn desktop_push(id: u64, item: Value) {
    desktop_control::push(id, &item);
    desktop_paired::push(id, &item);
    peer::push(&item);
    if item["k"] == "pageTurn" && item["typed"] == true {
        desktop_control::typed(id, &item);
    }
    if item["k"] == "command"
        && let Some(tab) = item["tab"].as_str()
        && let Some(ctx) = ctx_of(id)
        && let Some(lane) = ctx.with(|pool| pool.entry(tab)?.local_lane.clone())
    {
        // Stock has no draft command: like a window's own report, it goes to the bridge or the adapter.
        if matches!(
            item["command"]["type"].as_str(),
            Some("set_next_prompt_draft" | "set_idle_compaction_draft")
        ) {
            let tab = tab.to_owned();
            spawn(async move {
                let _ = desktop_gui::page(&ctx, &tab, &json!({"command":item["command"]})).await;
            });
            return;
        }
        let command = crate::sidecar::LocalCommand::internal(item["command"].clone());
        spawn(async move {
            let _ = lane
                .command(command, std::time::Duration::from_secs(30))
                .await;
        });
    }
    // The receipt in the session's own file: which request was answered, and by whom.
    if item["k"] == "workAnswer"
        && let Some(tab) = item["tab"].as_str()
        && let Some(ctx) = ctx_of(id)
        && let Some(lane) = ctx.with(|pool| {
            let entry = pool.entry(tab)?;
            entry
                .backend
                .as_ref()
                .is_none_or(|backend| backend.kind() == crate::agent::BackendKind::Omp)
                .then(|| entry.local_lane.clone())?
        })
    {
        let receipt = json!({"target": tab, "requestId": item["requestId"], "actor": item["actor"],
            "at": momo_base::clock::now_ms() as i64});
        spawn(async move {
            let _ = lane
                .bridge(
                    "agent_control.workAnswer",
                    &receipt,
                    crate::sidecar::COMMAND_TIMEOUT,
                )
                .await;
        });
    }
    if item["k"] == "changed"
        && let (Some(file), Some(key)) = (item["file"].as_str(), item["key"].as_str())
        && let Some(ctx) = ctx_of(DESKTOP)
    {
        session_prefs::changed(&ctx, file, key);
    }
    if (item["k"] == "shown" && item["first"] == true
        || item["k"] == "unshown" && item["last"] == true)
        && let Some(tab) = item["tab"].as_str()
        && let Some(ctx) = ctx_of(id)
    {
        session_prefs::shown_changed(&ctx, tab);
    }
    if item["k"] == "desktopWindowCwd"
        && let Some(ctx) = ctx_of(id)
    {
        ctx.with(|pool| {
            if let Some(desktop) = &pool.desktop {
                desktop.events.send("desktop.cwd", &item);
            }
        });
    }
}

impl Ctx {
    fn desktop_lane(&self, item: &Value) -> R<Value> {
        let tab = item["tab"]
            .as_str()
            .ok_or_else(|| Fault::new("invalid_params", "Missing tab"))?;
        let win = item["win"]
            .as_i64()
            .ok_or_else(|| Fault::new("invalid_params", "Missing window"))?;
        if !self.with(|pool| pool.windows.contains_key(&win)) {
            return Err(Fault::new("window_closed", "The desktop window closed"));
        }
        if item["device"].is_string() {
            return self.with(|pool| {
                pool.desktop
                    .as_mut()
                    .ok_or_else(no_desktop)?
                    .paired_lane(tab, item)
            });
        }
        let (runtime, events, prefs, profile, bridge) = self.with(|pool| {
            let desktop = pool.desktop.as_ref().ok_or_else(no_desktop)?;
            Ok::<_, Fault>((
                desktop.lane_runtime.clone(),
                desktop.events.clone(),
                desktop.inputs["prefs"].clone(),
                desktop.profile.clone(),
                desktop.bridge.clone(),
            ))
        })?;
        let lane = item["lane"].as_str().unwrap_or(tab);
        let mut bytes = [0; 16];
        momo_base::sys::random(&mut bytes).map_err(Fault::io)?;
        let tag = momo_base::hex(&bytes);
        let selected = selection::launch_account(item)?;
        let saved = &item["restoredAccount"];
        // A chat on another backend has its person's sections before its first turn; a change comes later.
        let settings = prefs
            .as_str()
            .and_then(|file| crate::prefs::store(file).ok())
            .map(Value::Object)
            .unwrap_or_default();
        let sections = crate::sidecar::person_sections(&settings);
        let mut params = json!({
            "tab":lane,"processTag":tag,"seq":1,"route":true,"bridge":true,
            "workerScratch":item["parentSession"].is_string() || item["parentUnknown"] == true,
            "controlEnv":desktop_control::control_env(),
            "itemsFile":crate::agentctl::service::desktop::items_file(&profile),
            "itemWorkerTab":tab,
            "eventFilter":desktop_events::AGENT_EVENTS,
            "ledgerFile":profile.join("omp-pids.json"),
            "heldQueueFile":profile.join("held-queue.json"),
            "suggestFile":profile.join("next-prompt-kept.json"),"cwd":item["cwd"],"fresh":item["fresh"],
            "sessionPath":item["sessionPath"],"backend":item["backend"],"prefsFile":prefs,
            "accountId":selected["accountId"],"model":selected["model"],"subProvider":selected["subProvider"],
            "speed":selected["speed"],"effort":selected["effort"],"accountsDir":profile,
            "effortRole":saved["workerRoute"]["role"].as_str().or_else(|| saved["role"].as_str()),
            "resumeHandle":item["resumeHandle"],"sessionTitle":saved["sessionTitle"]["text"],
            "sessionTitleSource":saved["sessionTitle"]["source"],
            "suggestions":settings["nextPromptSuggestions"] != false,
            "suggestShown":false,
            "replyLanguage":sections["replyLanguage"],"userProfile":sections["userProfile"],
        });
        if win == peer::HOST {
            peer::item::bind_lane(tab, &mut params);
        }
        // The host already ranked a routed worker's siblings, including the
        // preflight backend pin and any image billing restrictions.
        if let Some(rotation) = selected.get("spawnRotation") {
            params["spawnRotation"] = rotation.clone();
        }
        if let Some(history) = item.get("initialHistory") {
            params["initialHistory"] = history.clone();
            params["initialGoal"] = item["initialGoal"].clone();
            params["spawnRotation"] = json!("already_selected");
            // A replacement lane has no handle carrying the old worker mark.
            params["resumeWorker"] =
                json!(self.with(|pool| pool.entry(tab).is_some_and(Pool::is_worker)));
        }
        let bot = item["botChat"].is_object();
        if bot {
            params["kind"] = json!("agent");
            params["botId"] = item["botChat"]["botChatId"].clone();
            params["botChatPort"] = item["botChat"]["botChatPort"].clone();
        }
        // A saved owner is a hard boundary. Do not rebind a missing account or start the
        // host's unconfigured CLI. The lane and ensure_started enforce the same account gate.
        if let Some(account) = selected["accountId"].as_str() {
            let binding = crate::accounts::resolve_session_isolation(account)
                .ok()
                .filter(|binding| {
                    item["backend"].is_null() || item["backend"] == json!(binding.backend)
                });
            let Some(binding) = binding else {
                return Ok(json!({"status":"error","cwd":item["cwd"],"statusPayload":{
                    "status":"error","failure":{"code":"needs_account"}
                }}));
            };
            params["isolatedEnv"] = json!(binding.isolated_env);
            params["backend"] = json!(binding.backend);
        }
        // Adapters read the host's configured servers and the bot owner's scope
        // on each turn. Never accept a config directory from a page.
        if params["backend"].is_object() && params["backend"]["kind"] != "omp" {
            params["agentDir"] = json!(crate::fs::path::omp_agent_dir());
        }
        let gate = desktop_worktree::candidate(item, &params["backend"]);
        params["gateOnOpen"] = gate.into();
        let call = crate::server::Call {
            params: serde_json::value::to_raw_value(&params).map_err(Fault::internal)?,
            bin: None,
            scope: crate::server::Scope::detached(),
            events,
        };
        let mut launch = crate::sidecar::PoolLaunch::from_call(&call, bot)?;
        if !bot
            && lane == tab
            && item["fresh"] == true
            && item.get("initialHistory").is_none()
            && let Some(worker) = self.with(|pool| pool.entry(tab)?.worker_pool.clone())
        {
            launch.set_worker_pool(worker);
        }
        // As in open_local_lane, bind the inbox synchronously on the hub, but
        // run the lane's journal, child I/O and adapter tasks on the server.
        let (_, exited) = {
            let _server = runtime.enter();
            desktop_launch::open(launch, call.events, bridge, tag.clone())?
        };
        self.with(|pool| {
            if let Some(entry) = pool.entry_mut(tab) {
                entry.process_tag = Some(tag);
            }
        });
        spawn(async move {
            let _ = exited.await;
        });
        self.with(|pool| {
            if lane == tab
                && let Some(desktop) = &mut pool.desktop
            {
                desktop.next.insert(tab.into(), 2 + u64::from(gate));
            }
        });
        Ok(
            json!({"lane":lane,"cwd":item["cwd"],"status":"asleep","statusPayload":{"status":"asleep"},
            "backend":params["backend"],"accountId":params["accountId"],"modelId":params["model"],
            "subProvider":params["subProvider"],"botChatId":if bot {&params["botId"]} else {&item["restoredBotId"]}}),
        )
    }

    fn begin_quit(&self, events: &crate::server::Events) {
        self.with(|pool| {
            if pool
                .desktop
                .as_ref()
                .is_some_and(|d| d.events.same_output(events))
            {
                pool.quitting = true;
            }
        });
    }

    /// AgentControl interprets a released session as an explicit close. A quit
    /// releases only the live tab. Its saved session and assignment survive.
    fn prepare_control_activity(&self, activity: &mut Value) {
        if activity["type"] == "released" && self.with(|pool| pool.quitting) {
            activity["session"] = Value::Null;
        }
    }

    async fn save_desktop(&self) -> R<()> {
        let Some((wins, file, events)) = self.with(|pool| {
            let owner = pool
                .desktop
                .as_ref()
                .filter(|d| d.saving && !pool.quitting)?;
            Some((
                owner.published.clone(),
                owner.inputs["prefs"].as_str()?.to_owned(),
                owner.events.clone(),
            ))
        }) else {
            return Ok(());
        };
        let stored = crate::prefs::get(&file, "tabLayouts")?.unwrap_or_default();
        let layouts = self
            .desktop_layouts_to_save(json!({"windows":wins,"quitApproved":false,"stored":stored}))
            .await?;
        if !layouts.is_null() && !self.with(|pool| pool.quitting) {
            crate::prefs::set(&file, "tabLayouts", layouts)?;
            crate::prefs::delete(&file, "tabLayout")?;
        }
        for win in wins {
            if let Some(cwd) = self.window_cwd(win) {
                let layout = self.recovery_layout(win).await?;
                // Include visibility in the first snapshot too: the document may have
                // reported its state before the shell published this window.
                let paused =
                    self.with(|pool| pool.windows.get(&win).is_some_and(|w| w.streams_paused));
                events.send(
                    "desktop.snapshot",
                    &json!({"win":win,"cwd":cwd,"layout":layout,"streamsPaused":paused}),
                );
            }
        }
        Ok(())
    }
}

/// Rebuild every surviving window before allowing another layout write. Reconnection
/// uses the shell's last acknowledged snapshots, never a fresh copy of the startup list.
pub(crate) async fn start_desktop(
    events: crate::server::Events,
    profile: std::path::PathBuf,
    argv: Vec<String>,
    windows: Vec<Value>,
    recovering: bool,
    tools: Value,
) -> R<Value> {
    let lane_runtime = tokio::runtime::Handle::current();
    on_pool(None, move |existing| {
        Box::pin(async move {
            if existing.is_some() {
                return Err(Fault::new(
                    "instance_open",
                    "The desktop already has a pool",
                ));
            }
            open_desktop_pool(
                lane_runtime,
                events,
                profile,
                argv,
                windows,
                recovering,
                tools,
            )
            .await
        })
    })
    .await?
}

async fn open_desktop_pool(
    lane_runtime: tokio::runtime::Handle,
    events: crate::server::Events,
    profile: std::path::PathBuf,
    argv: Vec<String>,
    windows: Vec<Value>,
    recovering: bool,
    tools: Value,
) -> R<Value> {
    let prefs = profile.join("prefs.json").to_string_lossy().into_owned();
    let home = momo_base::paths::momo_home();
    let cwd = std::env::current_dir()
        .map_err(Fault::internal)?
        .to_string_lossy()
        .into_owned();
    let bots = json!({"root":momo_base::paths::bots_root(&home),"file":profile.join("bots.json")});
    let owner = crate::hub::Local {
        ask: desktop_ask,
        push: desktop_push,
    };
    crate::hub::open_desktop(&profile, owner, &tools)?;
    let mut options = turn::desktop_options(&profile);
    let (file, context) = crate::hub::desktop::runtime_log(&profile, &tools);
    options["stopLog"] = json!({"file":file,"context":context});
    crate::hub::open_local(&KIND, DESKTOP, &options, owner)?;
    let ctx = ctx_of(DESKTOP).ok_or_else(no_desktop)?;
    let builtin = std::path::PathBuf::from(
        tools["builtinDir"]
            .as_str()
            .ok_or_else(|| Fault::invalid_params("Missing desktop resources"))?,
    );
    let bridge = builtin.with_file_name("gui-bridge");
    if let Err(error) = crate::omp::reap_desktop(&profile, &bridge).await {
        eprintln!(
            "momo-core: could not reconcile the previous session ledger ({})",
            error.code
        );
    }
    desktop_control::open(&events, &profile, builtin, &lane_runtime).await?;
    desktop_gui::mcp::start_refresh();
    crate::routines::sidebar_projects::start_desktop(
        events.clone(),
        profile.clone(),
        prefs.clone(),
        vec![
            momo_base::paths::chats_dir(&home)
                .to_string_lossy()
                .into_owned(),
        ],
        bots["root"].as_str().map(str::to_owned),
        crate::hub::desktop::projects_changed,
    )?;
    crate::sessions::ipc::start_desktop(events.clone(), &profile, &cwd, bots.clone());
    ctx.with(|pool| {
        pool.window_tabs_hook = true;
        pool.desktop = Some(Desktop {
            lane_runtime,
            slot: desktop_slot::Host::new(),
            removing: Default::default(),
            events: events.clone(),
            profile: profile.clone(),
            bridge,
            inputs: json!({"prefs":prefs,"bots":bots,"argv":argv,"processCwd":cwd,"locale":tools["locale"],
                    "hostWaitMs":(tools["testRemoteLoopback"] == true)
                        .then(|| std::env::var("MOMO_TEST_HOST_WAIT_MS").ok()?.parse::<u64>().ok()).flatten(),
                    "home":std::env::home_dir().unwrap_or_else(||home.clone()),"momoHome":home}),
            published: Vec::new(),
            saving: false,
            next: HashMap::new(),
            paired: Default::default(),
        });
    });
    desktop_watch::start(&ctx);
    desktop_checkout::start(&ctx);
    desktop_resume::open(profile, tools["online"].as_bool().unwrap_or(true))?;
    let mut requests = Vec::new();
    let (path, explicit) = momo_base::fs::startup_cwd(&argv, None, &cwd, &home.to_string_lossy());
    if !recovering {
        if explicit {
            requests.push(json!({"cwd":path}));
        } else {
            let saved = layout::saved_layouts(
                &crate::prefs::get(&prefs, "tabLayouts")?.unwrap_or_default(),
                &crate::prefs::get(&prefs, "tabLayout")?.unwrap_or_default(),
                serde_json::from_value(bots).ok(),
            )
            .await?;
            requests.extend(saved.into_iter().map(|layout| json!({"layout":layout})));
            if requests.is_empty() {
                requests.push(json!({"skipLayout":true}));
            }
        }
    }
    reattach_desktop_windows(&ctx, windows, recovering, &home).await?;
    Ok(
        json!({"windows":requests, "explicit":explicit, "language":crate::prefs::get(&prefs,"language")?}),
    )
}

async fn reattach_desktop_windows(
    ctx: &Ctx,
    windows: Vec<Value>,
    recovering: bool,
    home: &std::path::Path,
) -> R<()> {
    for window in windows {
        let win = window["win"]
            .as_i64()
            .filter(|n| *n > 0)
            .ok_or_else(|| Fault::new("invalid_params", "Missing desktop window"))?;
        let cwd = window["cwd"]
            .as_str()
            .ok_or_else(|| Fault::new("invalid_params", "Missing desktop cwd"))?;
        let cwd = windows::window_folder(Some(cwd), Some(home))?;
        ctx.set_window_cwd(&P(json!({"win":win,"cwd":cwd,"register":true})))?;
        // Restore the gate before attaching any pane, including the fallback tab.
        if window["streamsPaused"] == true {
            ctx.with(|pool| {
                pool.windows
                    .get_mut(&win)
                    .expect("registered")
                    .streams_paused = true
            });
        }
        let mut restored = 0;
        if window["layout"].is_object() {
            restored = ctx
                .restore_window(win, &window["layout"], recovering)
                .await?;
        }
        if restored == 0 {
            ctx.with(|pool| {
                pool.windows.get_mut(&win).expect("registered").spawn =
                    Some(json!({"tab":windows::placeholder(&cwd)}))
            });
            if !ctx.attach_desktop_window(win, None).await? {
                return Err(Fault::new(
                    "restore_failed",
                    "Could not restore the window's tab",
                ));
            }
        }
        ctx.with(|pool| pool.desktop.as_mut().expect("desktop").published.push(win));
    }
    Ok(())
}

pub(crate) async fn desktop_request(request: Value) -> R<Value> {
    on_pool(Some(DESKTOP), move |ctx| {
        Box::pin(async move {
            let ctx = ctx.ok_or_else(no_desktop)?;
            ctx.with(|pool| {
                let mut inputs = pool.desktop.as_ref().ok_or_else(no_desktop)?.inputs.clone();
                for key in [
                    "layout",
                    "cwd",
                    "skipLayout",
                    "sessionPath",
                    "page",
                    "kind",
                    "device",
                ] {
                    if let Some(v) = request.get(key) {
                        inputs[key] = v.clone();
                    }
                }
                Ok(inputs)
            })
        })
    })
    .await?
}

pub(crate) async fn desktop_window(action: String, win: i64, quitting: bool) -> R<Value> {
    on_pool(Some(DESKTOP), move |ctx| {
        Box::pin(async move {
            let ctx = ctx.ok_or_else(no_desktop)?;
            match action.as_str() {
                "attach" => return Ok(json!(ctx.attach_desktop_window(win, None).await?)),
                "close" => {
                    ctx.with(|pool| {
                        if let Some(d) = &mut pool.desktop {
                            d.published.retain(|id| *id != win);
                            pool.quitting |= quitting;
                        }
                    });
                    ctx.window_closed(win).await?;
                }
                "publish" => {
                    if ctx.window_cwd(win).is_none() {
                        return Err(Fault::new("window_closed", "The desktop window closed"));
                    }
                    ctx.with(|pool| {
                        if let Some(d) = &mut pool.desktop
                            && !d.published.contains(&win)
                        {
                            d.published.push(win)
                        }
                    });
                }
                "ready" => {
                    if ctx.with(|pool| pool.quitting) {
                        return Ok(Value::Null);
                    }
                    ctx.with(|pool| {
                        if let Some(d) = &mut pool.desktop {
                            d.saving = true
                        }
                    });
                    // Before the interrupted turns go on: a phone's own go on in its tabs.
                    crate::hub::desktop::restore_devices().await;
                    desktop_resume::launch().await?;
                    desktop_resume::sync(&ctx).await?;
                }
                _ => {
                    return Err(Fault::new(
                        "invalid_params",
                        "Unknown desktop window operation",
                    ));
                }
            }
            ctx.save_desktop().await?;
            Ok(Value::Null)
        })
    })
    .await?
}

pub(crate) async fn prepare_desktop_window(pool: u64, win: i64, request: Value) -> R<Value> {
    on_pool(Some(pool), move |ctx| {
        Box::pin(async move {
            ctx.ok_or_else(|| Fault::new("no_instance", "The desktop pool was lost"))?
                .prepare_desktop_window(win, P(request))
                .await
        })
    })
    .await?
}

pub(crate) async fn confirm_desktop_window(pool: u64, win: i64, plan: Value) -> R<()> {
    on_pool(Some(pool), move |ctx| {
        Box::pin(async move {
            if let Some(ctx) = ctx {
                ctx.with(|pool| {
                    if let Some(window) = pool.windows.get_mut(&win) {
                        window.spawn = Some(plan);
                    }
                });
            }
        })
    })
    .await
}

/// Resolve the shown tab once. Only a tab whose cwd is external to the pool needs a live handle read.
pub(crate) async fn ipc_workspace(
    win: i64,
    tab: Option<String>,
) -> Result<crate::ipc::fs::Workspace, Fault> {
    use crate::ipc::fs::Workspace;
    on_pool(None, move |ctx| {
        Box::pin(async move {
            let Some(ctx) = ctx else {
                return Ok(Workspace::Local(None));
            };
            let tab = tab.as_deref().filter(|id| !id.is_empty());
            let entry = ctx.with(|pool| {
                Ctx::entry_for_window(pool, win, tab)
                    .map(|e| (e.tab_id.clone(), e.device.clone(), e.cwd.clone()))
            });
            let Some((tab_id, device, cwd)) = entry else {
                return Ok(Workspace::Local(
                    tab.is_none().then(|| ctx.window_cwd(win)).flatten(),
                ));
            };
            if let Some(device) = device {
                return Ok(Workspace::Remote { device, tab_id });
            }
            let cwd = match cwd {
                Some(cwd) => cwd,
                None => ctx.cwd_of(&tab_id).await?,
            };
            Ok(Workspace::Local(Some(cwd)))
        })
    })
    .await?
}

/// Register after the file check, in the same pool turn as the liveness check. A close that
/// won the race refuses the stream, and a later close revokes it through `window_closed`.
pub(crate) async fn register_media(
    win: i64,
    register: impl FnOnce() -> R<Value> + Send + 'static,
) -> R<Value> {
    on_pool(None, move |ctx| {
        Box::pin(async move {
            if !ctx.is_some_and(|ctx| ctx.with(|pool| pool.windows.contains_key(&win))) {
                return Err(Fault::new("port_error", "The media window closed"));
            }
            register()
        })
    })
    .await?
}

/// Check a project transfer against one snapshot of its local sessions, including a turn preparing to start.
pub(crate) async fn project_sessions_busy(paths: Vec<String>) -> R<bool> {
    if paths.is_empty() {
        return Ok(false);
    }
    on_pool(None, move |ctx| {
        Box::pin(async move {
            let ctx = ctx.ok_or_else(|| {
                Fault::new("profiles_unavailable", "The desktop pool is not open")
            })?;
            Ok(paths.iter().any(|path| ctx.session_running(path, None)))
        })
    })
    .await?
}

/// The Terminal panel's tab `tab` of window `win` (`ipc/terminal.rs`), with this computer's tab's folder. None: no pool
/// or no such tab there.
pub(crate) async fn terminal_target(
    win: i64,
    tab: String,
) -> R<Option<crate::ipc::terminal::TabTarget>> {
    on_pool(None, move |ctx| {
        Box::pin(async move {
            let Some(ctx) = ctx else {
                return Ok(None);
            };
            let entry = ctx.with(|pool| {
                Ctx::entry_for_window(pool, win, Some(&tab)).map(|e| {
                    let target = crate::ipc::terminal::TabTarget {
                        tab: e.tab_id.clone(),
                        device: e.device.clone(),
                        owner_win: e.win_id,
                        session_file: e.session_file.clone(),
                        cwd: e.cwd.clone().unwrap_or_default(),
                    };
                    (target, e.cwd.is_none() && e.device.is_none())
                })
            });
            let Some((mut target, ask_cwd)) = entry else {
                return Ok(None);
            };
            if ask_cwd {
                target.cwd = ctx.cwd_of(&target.tab).await?;
            }
            Ok(Some(target))
        })
    })
    .await?
}

/// Read the live tab on the same hub as memoryTabs and releaseIdle.
pub(crate) async fn ipc_resources(request: crate::ipc::resources::PoolRequest) -> R<Value> {
    use crate::ipc::resources::PoolRequest;
    on_pool(None, move |ctx| {
        Box::pin(async move {
            let Some(ctx) = ctx else {
                return Ok(match request {
                    PoolRequest::MemoryTabs => json!([]),
                    PoolRequest::GiveBack(_) => json!("busy"),
                    PoolRequest::SleepWorkspace(_) => json!({"slept":[],"kept":[]}),
                });
            };
            match request {
                PoolRequest::MemoryTabs => ctx.memory_tabs().await,
                PoolRequest::SleepWorkspace(path) => {
                    let inside = ctx.workspace_tabs(&path).await?;
                    Ok(ctx.sleep_tabs(inside).await)
                }
                PoolRequest::GiveBack(tab) => {
                    let identity = || {
                        ctx.with(|pool| {
                            pool.entry(&tab)
                                .filter(|entry| !entry.hosted_view && entry.device.is_none())
                                .map(|entry| entry.seq)
                        })
                    };
                    let Some(seq) = identity() else {
                        return Ok(json!("busy"));
                    };
                    let tabs = ctx.memory_tabs().await?;
                    let row = tabs
                        .as_array()
                        .and_then(|rows| rows.iter().find(|row| row["tabId"] == tab));
                    if let Some(row) = row
                        && crate::ipc::resources::can_give_back(row).await
                        && identity() == Some(seq)
                        && ctx.try_sleep(&tab).await?.is_ok()
                    {
                        return Ok(json!("released"));
                    }
                    Ok(json!("busy"))
                }
            }
        })
    })
    .await?
}

/// `tab:seen-since-run` served by the core itself (was main's `seenSinceRun`): the tabs a person
/// looked at after their last run ended. No pool yet: none.
pub(crate) async fn ipc_seen_since_run(id: Option<u64>) -> Result<Value, Fault> {
    on_pool(id, |ctx| {
        Box::pin(async move { ctx.map_or_else(|| json!([]), |ctx| json!(ctx.seen_since_run())) })
    })
    .await
}

/// Only the owning window may reply. Another window can be viewing the same tab.
pub(crate) async fn ipc_answer_close(
    win: i64,
    tab: String,
    answer: crate::agentctl::service::types::CloseAnswer,
) -> R<()> {
    on_pool(None, move |ctx| {
        Box::pin(async move {
            if ctx.is_some_and(|ctx| ctx.window_of_tab(&tab) == win) {
                crate::agentctl::service::sessions::answer_close(&tab, answer);
            }
        })
    })
    .await
}

/// Resolve once on the hub thread. A viewer can only address tabs shown in that window.
/// Preserve a paired tab's preflight refusal separately from an absent target.
pub(crate) enum CommandTarget {
    Local(String, crate::sidecar::LocalLane),
    Peer(std::sync::Arc<crate::remote::devices::tab::RemoteTab>),
    PeerUnavailable(Fault),
}

pub(crate) async fn ipc_command_target(
    id: Option<u64>,
    win: i64,
    tab: Option<String>,
) -> R<Option<CommandTarget>> {
    on_pool(id, move |ctx| {
        Box::pin(async move {
            let Some(ctx) = ctx else { return Ok(None) };
            let target = ctx.with(|pool| {
                let entry = Ctx::entry_for_window(pool, win, tab.as_deref())?;
                if entry.hosted_view {
                    return None;
                }
                if entry.device.is_some() {
                    let remote = entry.remote_tab()?;
                    let target = match remote.command_refusal(&entry.status) {
                        Some(error) => {
                            CommandTarget::PeerUnavailable(Fault::new(error.code, error.message))
                        }
                        None => CommandTarget::Peer(remote),
                    };
                    return Some((target, None));
                }
                let tab = entry.tab_id.clone();
                let lane = entry.local_lane.clone()?;
                if entry.status != "ready" && !entry.is_starting() {
                    return None;
                }
                let startup = pool.entry_mut(&tab)?.command_start();
                Some((CommandTarget::Local(tab, lane), startup))
            });
            let Some((target, startup)) = target else {
                return Ok(None);
            };
            if let Some(startup) = startup {
                startup.settle(&ctx, win).await?;
            }
            Ok(Some(target))
        })
    })
    .await?
}

/// Pin the addressed entry and stock process before recording any stop effects. Once recorded,
/// a lost process returns a delivery failure and cannot redirect the stop to its replacement.
pub(crate) async fn ipc_abort(
    win: i64,
    tab: Option<String>,
    stop: Value,
    command: crate::sidecar::LocalCommand,
    timeout: std::time::Duration,
) -> R<Option<Value>> {
    on_pool(None, move |ctx| {
        Box::pin(async move {
            let Some(ctx) = ctx else { return Ok(None) };
            ipc_abort_in(&ctx, win, tab, stop, command, timeout).await
        })
    })
    .await?
}

async fn ipc_abort_in(
    ctx: &Ctx,
    win: i64,
    tab: Option<String>,
    mut stop: Value,
    command: crate::sidecar::LocalCommand,
    timeout: std::time::Duration,
) -> R<Option<Value>> {
    let target = ctx.with(|pool| {
        let entry = Ctx::entry_for_window(pool, win, tab.as_deref())?;
        if entry.device.is_some() || entry.hosted_view || entry.status != "ready" {
            return None;
        }
        let (seq, tab, lane_id, lane) = (
            entry.seq,
            entry.tab_id.clone(),
            entry.page.lane.clone()?,
            entry.local_lane.clone()?,
        );
        // Revoke queued work before even asking the old lane for its spawn.
        let cancelled = pool.entry_mut(&tab)?.stop_quota_retry();
        Some((seq, tab, lane_id, lane, cancelled))
    });
    let Some((seq, tab, lane_id, lane, cancelled)) = target else {
        return Ok(None);
    };
    if cancelled {
        ctx.flush_quota(&tab);
        ctx.forward_status(&tab).await?;
        ctx.announce_run(&tab).await?;
    }
    let Some(spawn) = lane.stop_spawn().await else {
        return Ok(None);
    };
    let log = ctx.with(|pool| {
        let entry = pool
            .entry_mut(&tab)
            .filter(|e| e.seq == seq && e.shown_in(win) && e.page.lane.as_deref() == Some(&lane_id))
            .ok_or_else(|| Fault::new("tab_closed", "The stopped tab is no longer open"))?;
        entry.tracking.stopped = true;
        stop["tab"] = json!(tab);
        stop["session"] = json!(entry.session_file);
        Ok::<_, Fault>(pool.stop_log.clone())
    })?;
    ctx.on_running_change().await?;
    if let Some(log) = log
        && let Err(error) = log.record(stop)
    {
        eprintln!("momo-core: could not record the stop: {}", error.message);
    }
    lane.command_for_spawn(command, timeout, Some(spawn)).await
}

/// Requests and sticky extension state are scoped to the caller's pool window (including a paired page).
pub(crate) async fn ipc_extension_ui(
    id: Option<u64>,
    win: i64,
    open_requests: bool,
) -> Result<Value, Fault> {
    on_pool(id, move |ctx| {
        Box::pin(async move {
            ctx.map_or_else(
                || json!([]),
                |ctx| {
                    if open_requests {
                        ctx.open_requests(win)
                    } else {
                        ctx.extension_ui_state(win)
                    }
                },
            )
        })
    })
    .await
}

/// Admission and the claim of the question run on the pool thread before yielding to the lane.
pub(crate) async fn ipc_answer(
    id: Option<u64>,
    win: Option<i64>,
    tab: Option<String>,
    frame: Value,
    submitted: bool,
) -> Result<bool, Fault> {
    on_pool(id, move |ctx| {
        Box::pin(async move {
            let Some(ctx) = ctx else {
                return Ok(false);
            };
            if let Some(tab) = tab.as_deref()
                && !win.is_some_and(|win| ctx.tab_for_window_tab(win, tab).is_string())
            {
                return Ok(false);
            }
            if let Some(id) = frame["id"].as_str() {
                let (tx, rx) = tokio::sync::oneshot::channel();
                ctx.route_side_channel(
                    move |_, result| {
                        let _ = tx.send(result);
                    },
                    id,
                    &frame,
                    tab.as_deref(),
                    win,
                    None,
                    None,
                    submitted,
                );
                if rx
                    .await
                    .map_err(|_| Fault::new("internal", "The pool ended before answering"))??
                {
                    return Ok(true);
                }
            }

            // Older untracked requests without a tab id go to the window's active lane, if it still exists.
            if !submitted
                && ctx.out.id() != DESKTOP
                && tab.is_none()
                && let Some(win) = win
                && let Value::String(active) = ctx.tab_for_window(win)
            {
                ctx.out
                    .ask_later(
                        "sideChannelLater",
                        &json!({"tab":active, "frame":frame, "untracked":true}),
                    )
                    .await?;
                return Ok(true);
            }
            Ok(false)
        })
    })
    .await?
}

pub(crate) async fn ipc_held_sessions(id: Option<u64>) -> Result<Value, Fault> {
    on_pool(id, |ctx| {
        Box::pin(async move { ctx.map_or_else(|| json!([]), |ctx| ctx.window_session_files()) })
    })
    .await
}

pub(crate) async fn ipc_remote_opened(id: Option<u64>) -> Result<Value, Fault> {
    on_pool(id, move |ctx| {
        Box::pin(async move {
            match ctx {
                Some(ctx) => ctx.remote_opened_tabs().await,
                None => Ok(json!([])),
            }
        })
    })
    .await?
}

/// `wsl-host:project-get/set` served by the core itself (was main's `createWslProjectIpc` over
/// `sidecar.wslProjectIpcPort`): whether window `win`'s active tab is this computer's own tab of that window. No pool
/// yet: no.
pub(crate) async fn ipc_window_has_own_tab(win: i64) -> Result<bool, Fault> {
    on_pool(None, move |ctx| {
        Box::pin(async move { ctx.is_some_and(|ctx| ctx.window_has_own_tab(win)) })
    })
    .await
}

/// `bots:command`'s `createModels` (was main's `activeTabForWindow` over `routines.ipcPort.activeBotTab`): the tab
/// window `win` shows as its active one. No pool yet: none.
pub(crate) async fn ipc_active_tab_for_window(win: i64) -> Result<Option<String>, Fault> {
    on_pool(None, move |ctx| {
        Box::pin(async move {
            ctx.and_then(|ctx| ctx.active_tab_for_window(win).as_str().map(str::to_owned))
        })
    })
    .await
}

/// `tab:get-all` served by the core itself (was main's `tabsForWindow`): window `win`'s tabs in
/// acquisition order, each row with its `botChatId`. No pool yet: none.
pub(crate) async fn ipc_tabs_for_window(id: Option<u64>, win: i64) -> Result<Value, Fault> {
    on_pool(id, move |ctx| {
        Box::pin(async move {
            match ctx {
                Some(ctx) => Ok(Value::Array(ctx.tabs_for_window(win).await?)),
                None => Ok(json!([])),
            }
        })
    })
    .await?
}

/// `tab:reorder` served by the core itself (was main's `reorderWindowTabs`): window `win`'s tabs
/// in `order`, false unless it names exactly that window's tabs once each. The saved layout follows through main's
/// `onWindowTabsChanged` hook, as before.
pub(crate) async fn ipc_reorder_window_tabs(
    id: Option<u64>,
    win: i64,
    order: Vec<String>,
) -> Result<bool, Fault> {
    on_pool(id, move |ctx| {
        Box::pin(async move {
            match ctx {
                Some(ctx) => ctx.reorder_window_tabs(win, &order).await,
                None => Ok(false),
            }
        })
    })
    .await?
}

/// `tab:set-view` / `tab:set-active` served by the core itself (was main's `setTabView`): window
/// `win` focuses `focused` and wires full streams for `visible` (`split` and `remembered` as main sent them). False when
/// the pool refuses it, or there is no pool yet.
pub(crate) async fn ipc_set_tab_view(
    id: Option<u64>,
    win: i64,
    focused: String,
    visible: Vec<String>,
    split: Value,
    remembered: Option<Value>,
    observe: bool,
) -> Result<bool, Fault> {
    on_pool(id, move |ctx| {
        Box::pin(async move {
            let Some(ctx) = ctx else { return Ok(false) };
            let shown = ctx
                .set_tab_view(win, &focused, &visible, &split, remembered.as_ref())
                .await?;
            if shown
                && observe
                && let Err(fault) = ctx.observe_view(win, &visible).await
            {
                // Notification delivery never undoes an accepted view.
                eprintln!(
                    "momo-core: could not read the shown window: {} {}",
                    fault.code, fault.message
                );
            }
            Ok(shown)
        })
    })
    .await?
}

/// `tab:get-session-owner`'s pool half (was main's `sessionOwner`): the tab and window of the pool
/// that hold `path` (on `device`), else null.
pub(crate) async fn ipc_session_owner(
    id: Option<u64>,
    path: String,
    device: Option<String>,
) -> Result<Value, Fault> {
    on_pool(id, move |ctx| {
        Box::pin(async move {
            ctx.map_or(Value::Null, |ctx| {
                ctx.session_owner(&path, device.as_deref())
            })
        })
    })
    .await
}

/// Reject a missing or busy window tab before sending the account's isolated environment
/// to the mirror. The shared selection queue checks again when this request gets its turn.
#[cfg(test)]
pub(crate) async fn ipc_selection_refusal(
    id: Option<u64>,
    win: i64,
    tab: String,
) -> R<Option<&'static str>> {
    on_pool(id, move |ctx| {
        Box::pin(async move {
            let Some(ctx) = ctx else {
                return Some("tab_not_found");
            };
            ctx.with(|pool| {
                let Some(entry) = Ctx::entry_for_window(pool, win, Some(&tab)) else {
                    return Some("tab_not_found");
                };
                pool.selection_busy(entry).then_some("busy")
            })
        })
    })
    .await
}

/// What `setTabBackend` finds before it reserves anything: whether switching `tab` of window `win` to `backend` is a refusal (`Some(false)`:
/// not shown there), a no-op (`Some(true)`), or a real switch main's sidecar must make (`None`). A turn or switch in
/// flight is a `busy` fault, a backend without an enabled account `no_account_for_backend`. No pool yet: a refusal.
#[cfg(test)]
pub(crate) async fn ipc_backend_plan(
    id: Option<u64>,
    win: i64,
    tab: String,
    backend: crate::agent::BackendId,
) -> Result<Option<bool>, Fault> {
    on_pool(id, move |ctx| {
        Box::pin(async move {
            let Some(ctx) = ctx else {
                return Ok(Some(false));
            };
            Ok(match ctx.backend_plan(win, &tab, backend)? {
                api::BackendPlan::Refused => Some(false),
                api::BackendPlan::Unchanged => Some(true),
                // Main can replace only a local sidecar. A hosted view or a tab running on a
                // peer cannot switch here and must never wake just to snapshot its history.
                api::BackendPlan::Switch { .. } => ctx.with(|pool| {
                    pool.entry(&tab)
                        .is_none_or(|entry| entry.hosted_view || entry.device.is_some())
                        .then_some(false)
                }),
            })
        })
    })
    .await?
}

/// Window `win` hears that its tab `tab` was closed for it (an agent's close: the window did not ask), as it hears a
/// tab whose session was deleted (`TAB_LIST_CHANGED` `closed`). No pool yet: nothing to tell.
pub(crate) async fn ipc_announce_closed(
    id: Option<u64>,
    win: i64,
    tab: String,
) -> Result<(), Fault> {
    on_pool(id, move |ctx| {
        Box::pin(async move {
            let Some(ctx) = ctx else {
                return Ok(());
            };
            ctx.send_tab_list(win, Some(&[tab]), None).await
        })
    })
    .await?
}

fn call(id: u64, method: &str, params: &RawValue) -> Outcome {
    let Some(ctx) = POOLS.with(|pools| pools.borrow().get(&id).cloned()) else {
        return Outcome::fault("no_instance", format!("No pool {id}"));
    };
    let params: Value = match serde_json::from_str(params.get()) {
        Ok(params) => params,
        Err(error) => return Outcome::fault("invalid_params", error.to_string()),
    };
    ctx.with(|pool| {
        if let Some(now) = params["now"].as_i64() {
            pool.now = now;
        }
        pool.window_tabs_hook = params["wt"].as_bool() == Some(true);
    });
    dispatch(ctx, method, P(params))
}

fn later<F>(work: F) -> Outcome
where
    F: Future<Output = R<Value>> + 'static,
{
    Outcome::Later(Box::pin(work))
}

fn now(value: Value) -> Outcome {
    Outcome::Now(Ok(value))
}

fn done(result: R<()>) -> R<Value> {
    result.map(|()| Value::Null)
}

fn dispatch(ctx: Ctx, method: &str, p: P) -> Outcome {
    match method {
        // ---- the tabs ----
        "acquire" => later(async move {
            let args = windows::Acquire {
                cwd: p.s("cwd")?,
                win: p.i("win")?,
                tab: p.s("tab")?,
                session_path: p.os("sessionPath"),
                kind: p.os("kind").unwrap_or_else(|| "agent".into()),
                worktree: p.has("worktree").then(|| p.v("worktree")),
                fresh: p.b("fresh"),
                placeholder: p.b("placeholder"),
                defer_start: p.b("deferStart"),
                title: p.os("title"),
                device: p.os("device"),
                task: p.os("task"),
                opener: p.os("opener"),
                agent_opened: p.b("agentOpened"),
                background: p.b("background"),
                remote_parent: false,
                former_ids: p.has("formerIds").then(|| p.strings("formerIds")),
                omp_sign_in: false,
                backend_preflight: false,
                backend: p
                    .has("backend")
                    .then(|| p.v("backend"))
                    .and_then(|v| serde_json::from_value::<crate::agent::BackendId>(v).ok()),
                account_id: p.os("accountId").filter(|s| !s.is_empty()),
                model_id: p.os("modelId").filter(|s| !s.is_empty()),
                sub_provider: p.os("subProvider").filter(|s| !s.is_empty()),
                resume_handle: p
                    .has("resumeHandle")
                    .then(|| p.v("resumeHandle"))
                    .and_then(|v| serde_json::from_value::<crate::agent::ResumeHandle>(v).ok()),
                bot_chat: None,
                worker_route: p.has("workerRoute").then(|| p.v("workerRoute")),
                role: p.os("role").filter(|s| !s.is_empty()),
            };
            let (ok, added) = ctx.acquire(args, None).await?;
            Ok(json!({"ok": ok, "added": added}))
        }),
        "selectionBusy" => {
            let tab = p.s("tab").unwrap_or_default();
            now(json!(ctx.with(|pool| {
                pool.entry(&tab)
                    .is_none_or(|entry| pool.selection_busy(entry))
            })))
        }
        "setTabBackend" => later(async move {
            let win = p.i("win")?;
            let tab = p.s("tab")?;
            let backend: crate::agent::BackendId =
                serde_json::from_value(p.v("backend")).map_err(Fault::invalid_params)?;
            Ok(ctx.set_tab_backend(win, &tab, backend).await?.to_value())
        }),
        "setTabSelection" => later(async move {
            let win = p.i("win")?;
            let tab = p.s("tab")?;
            let account_id = p.s("accountId")?;
            let model_id = p.s("modelId")?;
            let sub_provider = p.os("subProvider").filter(|s| !s.is_empty());
            let ok = ctx
                .set_tab_selection(win, &tab, &account_id, &model_id, sub_provider.as_deref())
                .await?;
            Ok(Value::from(ok))
        }),
        "recordTabSelection" => later(async move {
            let win = p.i("win")?;
            let tab = p.s("tab")?;
            let rollback = p.b("rollback");
            let account_id = p.os("accountId").filter(|s| !s.is_empty());
            let backend: Option<crate::agent::BackendId> =
                if p.has("backend") && !p.v("backend").is_null() {
                    Some(serde_json::from_value(p.v("backend")).map_err(Fault::invalid_params)?)
                } else {
                    None
                };
            let model_id = p.os("modelId").filter(|s| !s.is_empty());
            if !rollback && (account_id.is_none() || backend.is_none() || model_id.is_none()) {
                return Err(Fault::new(
                    "invalid_params",
                    "non-rollback recordTabSelection requires accountId, backend, and modelId",
                ));
            }
            let sub_provider = p.os("subProvider").filter(|s| !s.is_empty());
            let failover = p.b("failover");
            let preserve_resume_handle = p.b("preserveResumeHandle");
            let ok = ctx
                .record_tab_selection(
                    win,
                    &tab,
                    account_id.as_deref(),
                    backend,
                    model_id.as_deref(),
                    sub_provider.as_deref(),
                    rollback,
                    failover,
                    preserve_resume_handle,
                )
                .await?;
            Ok(Value::from(ok))
        }),
        "acquireHostedView" => later(async move {
            let ok = ctx
                .acquire_hosted_view(
                    p.i("win")?,
                    p.s("tab")?,
                    p.s("sessionPath")?,
                    &p,
                    p.b("background"),
                )
                .await?;
            Ok(Value::from(ok))
        }),
        "feed" => later(async move {
            done(
                ctx.feed(
                    &p.s("tab")?,
                    &p.s("event")?,
                    &p.v("payload"),
                    p.b("fromLink"),
                )
                .await,
            )
        }),
        "windowClosed" => later(async move { done(ctx.window_closed(p.i("win")?).await) }),
        "resnapshot" => {
            ctx.resnapshot(p.oi("win").unwrap_or_default());
            Outcome::done()
        }
        "immediate" => later(async move { done(ctx.immediate(&p.s("tab")?, &p.s("kind")?).await) }),
        "attachDesktopWindow" => later(async move {
            Ok(json!(
                ctx.attach_desktop_window(p.i("win")?, p.os("tab")).await?
            ))
        }),
        #[cfg(test)]
        "spawnPlan" => later(async move { windows::spawn_plan(&p).await }),
        "size" => now(Value::from(ctx.with(|pool| pool.entries.len()))),
        "tabFacts" => now(ctx.tab_facts(&p.s("tab").unwrap_or_default())),
        "tabSeen" => {
            ctx.tab_seen(&p.s("tab").unwrap_or_default());
            now(Value::Null)
        }
        "seenSinceRun" => now(Value::from(ctx.seen_since_run())),
        "isRequestOpen" => now(Value::from(ctx.is_request_open(
            &p.s("tab").unwrap_or_default(),
            &p.s("id").unwrap_or_default(),
        ))),
        "claimRequest" => now(ctx.claim_request(
            &p.s("tab").unwrap_or_default(),
            &p.s("id").unwrap_or_default(),
        )),
        "delegatedPrompt" => {
            ctx.delegated_prompt(
                &p.s("tab").unwrap_or_default(),
                p.s("text").unwrap_or_default(),
                p.0["revoke"].as_bool() == Some(true),
            );
            now(Value::Null)
        }
        // Where agentctl sent a question of a run another session started (`Ctx::route_ask`).
        "routeAsk" => later(async move {
            Ok(Value::from(
                ctx.route_ask(
                    &p.s("tab")?,
                    &p.s("id")?,
                    p.os("chat"),
                    p.0["escalate"].as_bool() == Some(true),
                )
                .await?,
            ))
        }),
        "releaseRequest" => {
            ctx.release_request(
                &p.s("id").unwrap_or_default(),
                p.oi("claim")
                    .and_then(|c| u64::try_from(c).ok())
                    .unwrap_or(0),
            );
            Outcome::done()
        }
        "guardAsk" => Outcome::Now(
            ctx.guard_ask(
                &p.s("id").unwrap_or_default(),
                p.oi("claim").and_then(|c| u64::try_from(c).ok()),
            )
            .map(|()| Value::Null),
        ),
        "restartHolds" => now(ctx.restart_holds()),
        "runningBridges" => later(async move { ctx.running_bridges().await }),
        "isHostedView" => now(Value::from(ctx.with(|pool| {
            pool.entry(&p.s("tab").unwrap_or_default())
                .is_some_and(|entry| entry.hosted_view)
        }))),
        // ---- paired devices' views ----
        "viewTarget" => now(ctx.view_target(&p.s("path").unwrap_or_default())),
        "deviceViewAdded" => {
            later(async move { done(ctx.device_view_added(&p.s("tab")?, view(&p)?).await) })
        }
        "deviceViewLeft" => {
            later(async move { done(ctx.device_view_left(&p.s("tab")?, view(&p)?).await) })
        }
        "deviceSnapshot" => now(ctx.device_snapshot(&p.s("tab").unwrap_or_default())),
        "deviceSubagentLevel" => now(Value::from(ctx.note_subagent_level(
            &p.s("tab").unwrap_or_default(),
            LevelKey::View(view(&p).unwrap_or(0)),
            &p.s("level").unwrap_or_default(),
        ))),
        "deviceAnswer" => later(async move {
            done(
                ctx.answer_from_device(&p.s("tab")?, &p.v("frame"), view(&p)?)
                    .await,
            )
        }),
        // ---- sessions ----
        "sessionRunning" => now(Value::from(
            ctx.session_running(&p.s("path").unwrap_or_default(), p.os("device").as_deref()),
        )),
        "stopSession" => later(async move {
            done(
                ctx.stop_session(
                    token(&p)?,
                    p.os("path").as_deref(),
                    p.os("device").as_deref(),
                    p.os("tab").as_deref(),
                )
                .await,
            )
        }),
        "closeSessionTab" => later(async move {
            done(
                ctx.close_session_tab(token(&p)?, &p.s("path")?, p.os("device").as_deref())
                    .await,
            )
        }),
        "commandForSession" => later(async move {
            done(
                ctx.command_for_session(
                    token(&p)?,
                    &p.s("path")?,
                    &p.v("command"),
                    p.os("device").as_deref(),
                )
                .await,
            )
        }),
        "routeSideChannel" => later(async move {
            let token = token(&p)?;
            ctx.route_side_channel(
                move |ctx, result| match result {
                    Ok(routed) => ctx.settle_ok(token, Value::Bool(routed)),
                    Err(error) => ctx.settle_err(token, Some(&error.code), &error.message),
                },
                &p.s("id")?,
                &p.v("frame"),
                p.os("tab").as_deref(),
                p.oi("responder"),
                p.oi("claim").and_then(|c| u64::try_from(c).ok()),
                p.os("answerBot")
                    .map(|bot| question_log::agent_actor(Some(&bot))),
                p.b("submitted"),
            );
            Ok(Value::Null)
        }),
        "releaseIdle" => {
            later(async move { done(ctx.release_idle(token(&p)?, &p.s("tab")?).await) })
        }
        "sleepWorkspace" => {
            later(async move { done(ctx.sleep_workspace(token(&p)?, &p.s("path")?).await) })
        }
        "settleFacts" => {
            later(async move { done(ctx.settle_facts(token(&p)?, &p.s("tab")?).await) })
        }
        "sessionOwner" => {
            now(ctx.session_owner(&p.s("path").unwrap_or_default(), p.os("device").as_deref()))
        }
        "sessionOwnerIsLive" => later(async move {
            Ok(Value::from(
                ctx.session_owner_is_live(&p.s("path")?, p.os("device").as_deref())
                    .await?,
            ))
        }),
        "foreignSessionOwner" => {
            now(ctx.foreign_session_owner(p.os("tab").as_deref(), &p.s("path").unwrap_or_default()))
        }
        "noteSessionFile" => later(async move {
            done(
                ctx.note_session_file(&p.s("tab")?, p.os("file").as_deref())
                    .await,
            )
        }),
        "adoptSessionCwd" => later(async move {
            Ok(Value::from(
                ctx.adopt_session_cwd(&p.s("tab")?, &p.s("cwd")?).await?,
            ))
        }),
        "sessionFileOf" => now(ctx.session_file_of(&p.s("tab").unwrap_or_default())),
        "tabForSession" => now(ctx.with(|pool| {
            pool.session_owners
                .get(&p.s("path").unwrap_or_default())
                .map_or(Value::Null, |owner| Value::from(owner.tab_id.clone()))
        })),
        // ---- windows ----
        "setWindowCwd" => Outcome::Now(ctx.set_window_cwd(&p)),
        "windowCwd" => Outcome::Now(p.i("win").map(|win| json!(ctx.window_cwd(win)))),
        "attachViewer" => later(async move {
            Ok(Value::from(
                ctx.attach_viewer(p.i("win")?, &p.s("tab")?).await?,
            ))
        }),
        "detachViewer" => later(async move {
            Ok(Value::from(
                ctx.detach_viewer(p.i("win")?, &p.s("tab")?).await?,
            ))
        }),
        "isShared" => now(Value::from(ctx.is_shared(&p.s("tab").unwrap_or_default()))),
        "setTabView" => later(async move {
            let visible = p.strings("visible");
            let remembered = p.has("remembered").then(|| p.v("remembered"));
            Ok(Value::from(
                ctx.set_tab_view(
                    p.i("win")?,
                    &p.s("focused")?,
                    &visible,
                    &p.v("split"),
                    remembered.as_ref(),
                )
                .await?,
            ))
        }),
        // Main's own release of a tab no window asked to close (worktree finalize's, a dormant Bots tab's).
        "releaseTab" => later(async move {
            let released = ctx
                .release_tab(&p.s("tab")?, None, None, false, false)
                .await?;
            Ok(Value::from(released))
        }),
        // What a paired page's live connections report of one of its tabs' Files edits (`FileEditReports.edits`).
        "fileEdits" => now(Value::from(
            FileEditGuard::parse(&p.0)
                .map_or(crate::web::file_edits::FileEdits::Unreported, |guard| {
                    crate::web::router::file_edits(
                        guard.host,
                        &guard.device,
                        p.0["tab"].as_str().unwrap_or(""),
                    )
                })
                .as_str(),
        )),
        "announceClosed" => later(async move {
            let closed = [p.s("tab")?];
            done(ctx.send_tab_list(p.i("win")?, Some(&closed), None).await)
        }),
        "bindWorktree" => later(async move {
            Ok(Value::from(
                ctx.bind_worktree(&p.s("tab")?, p.v("worktree"), p.0["ownsWorktree"] == true)
                    .await?,
            ))
        }),
        "activeTabForWindow" => now(ctx.active_tab_for_window(p.i("win").unwrap_or(0))),
        "tabsForWindow" => {
            later(async move { Ok(Value::Array(ctx.tabs_for_window(p.i("win")?).await?)) })
        }
        "reorderWindowTabs" => later(async move {
            Ok(Value::from(
                ctx.reorder_window_tabs(p.i("win")?, &p.strings("order"))
                    .await?,
            ))
        }),
        "tabForWindow" => now(ctx.tab_for_window(p.i("win").unwrap_or(0))),
        "tabForWindowTab" => {
            now(ctx.tab_for_window_tab(p.i("win").unwrap_or(0), &p.s("tab").unwrap_or_default()))
        }
        "tabTarget" => now(ctx.tab_target(p.i("win").unwrap_or(0), p.os("tab").as_deref())),
        "windowOfTab" => now(ctx.window_of_tab(&p.s("tab").unwrap_or_default())),
        "windowsShowingTab" => now(ctx.windows_showing_tab(&p.s("tab").unwrap_or_default())),
        "tabWindows" => now(ctx.tab_windows()),
        "controlTabs" => later(async move { ctx.control_tabs().await }),
        "extensionUiState" => now(ctx.extension_ui_state(p.i("win").unwrap_or(0))),
        "openRequests" => now(ctx.open_requests(p.i("win").unwrap_or(0))),
        "broadcastTargets" => now(ctx.broadcast_targets()),
        "tabIds" => now(ctx.tab_ids()),
        // ---- which tabs wait on one provider together (`model_wait.rs`) ----
        "modelWaitObserve" => {
            let events = p.v("events");
            ctx.model_wait_observe(
                &p.s("key").unwrap_or_default(),
                events.as_array().map_or(&[][..], Vec::as_slice),
            );
            Outcome::done()
        }
        "modelWaitForget" => {
            ctx.model_wait_forget(&p.s("key").unwrap_or_default());
            Outcome::done()
        }
        "modelWaitHostCounts" => {
            ctx.model_wait_host_counts(&p.s("scope").unwrap_or_default(), &p.v("counts"));
            Outcome::done()
        }
        "modelWaitLocal" => now(ctx.model_wait_local()),
        // ---- notes from the windows and handlers ----
        "hasDraft" => now(Value::from(ctx.has_draft(&p.s("tab").unwrap_or_default()))),
        "noteDraft" => now(Value::from(ctx.note_draft(
            &p.s("tab").unwrap_or_default(),
            p.i("win").unwrap_or(0),
            &p.s("command").unwrap_or_default(),
            p.b("empty"),
        ))),
        "noteSubagentLevel" => now(Value::from(ctx.note_subagent_level(
            &p.s("tab").unwrap_or_default(),
            LevelKey::Window(p.i("win").unwrap_or(0)),
            &p.s("level").unwrap_or_default(),
        ))),
        "noteModeChanged" => {
            ctx.note_mode_changed(&p.s("tab").unwrap_or_default(), p.i("win").ok());
            Outcome::done()
        }
        "noteSessionName" => {
            later(async move { done(ctx.note_session_name(&p.s("tab")?, &p.s("title")?).await) })
        }
        "noteStopped" => later(async move { done(ctx.note_stopped(&p.s("tab")?).await) }),
        "noteUnstarted" => {
            later(async move { done(ctx.note_unstarted(&p.s("tab")?, p.b("unstarted")).await) })
        }
        "noteTouched" => later(async move { done(ctx.note_counter(&p.s("tab")?, true).await) }),
        "notePrompted" => later(async move { done(ctx.note_counter(&p.s("tab")?, false).await) }),
        "pendingStart" => now(ctx.with(|pool| {
            let Some(entry) = p.0["tab"].as_str().and_then(|tab| pool.entry_mut(tab)) else {
                return Value::Null;
            };
            if p.0["dispatch"].as_bool() == Some(true) {
                let request_id = p.0["requestId"]
                    .as_str()
                    .filter(|id| !id.is_empty())
                    .map(str::to_string);
                let dispatched = p.0["token"].as_u64().is_some_and(|token| {
                    entry.tracking.run.dispatch_pending_start(token, request_id)
                });
                Value::Bool(dispatched)
            } else if p.0["active"].as_bool() == Some(true) {
                Value::from(entry.tracking.run.begin_pending_start())
            } else {
                let removed = p.0["token"]
                    .as_u64()
                    .is_some_and(|token| entry.tracking.run.cancel_pending_start(token));
                Value::Bool(removed)
            }
        })),
        "noteSignIn" => {
            let login = p.has("login").then(|| {
                let login = p.v("login");
                (
                    login["providerId"].as_str().unwrap_or("").to_string(),
                    login["error"].as_str().map(str::to_string),
                )
            });
            ctx.note_sign_in(&p.s("tab").unwrap_or_default(), p.b("active"), login);
            Outcome::done()
        }
        "signInActive" => now(Value::from(
            ctx.sign_in_active(&p.s("tab").unwrap_or_default()),
        )),
        "setAwaitingConnection" => later(async move {
            done(
                ctx.set_awaiting_connection(&p.s("tab")?, p.b("awaiting"))
                    .await,
            )
        }),
        "setResuming" => {
            later(async move { done(ctx.set_resuming(&p.s("tab")?, p.b("resuming")).await) })
        }
        "setCutOff" => {
            later(async move { done(ctx.set_cut_off(&p.s("tab")?, p.os("cutOff")).await) })
        }
        "resumeRank" => now(Value::from(
            ctx.resume_rank(&p.s("tab").unwrap_or_default()),
        )),
        "setScheduledRetry" => later(async move {
            let retry = p.has("retry").then(|| p.v("retry"));
            done(ctx.set_scheduled_retry(&p.s("tab")?, retry).await)
        }),
        "startTab" => later(async move { Ok(Value::from(ctx.start_tab(&p.s("tab")?).await?)) }),
        "ensureStarted" => later(async move { done(ctx.ensure_started(&p.s("tab")?).await) }),
        "deviceSessionFiles" => now(ctx.device_session_files(&p.s("device").unwrap_or_default())),
        "closeHostDeletedSessions" => later(async move {
            // `backend`: whose native session ids the paths are; the tombstones then block only that backend's.
            let backend = p
                .has("backend")
                .then(|| p.v("backend"))
                .and_then(|v| serde_json::from_value::<crate::agent::BackendId>(v).ok());
            ctx.close_host_deleted_sessions(&p.s("device")?, &p.strings("paths"), backend)
                .await
        }),
        "setTabTask" => {
            later(async move { done(ctx.set_tab_task(&p.s("tab")?, &p.s("task")?).await) })
        }
        "formerTabIds" => now(json!(ctx.former_tab_ids(&p.s("tab").unwrap_or_default()))),
        "setTabOpener" => later(async move {
            done(
                ctx.set_tab_opener(&p.s("tab")?, p.os("opener").as_deref())
                    .await,
            )
        }),
        // ---- what other parts of main read ----
        "resumeFacts" => later(async move { ctx.resume_facts().await }),
        "ownerLanes" => later(async move { ctx.owner_lanes().await }),
        "summarySources" => now(ctx.summary_sources()),
        "summaryFactsAll" => later(async move {
            let sources: Vec<(String, Option<String>)> =
                p.0.get("sources")
                    .and_then(Value::as_array)
                    .map(|sources| {
                        sources
                            .iter()
                            .map(|source| {
                                (
                                    source["tab"].as_str().unwrap_or("").to_string(),
                                    source["ask"].as_str().map(str::to_string),
                                )
                            })
                            .collect()
                    })
                    .unwrap_or_default();
            ctx.summary_facts_all(&sources).await
        }),
        "summaryFacts" => later(async move {
            ctx.summary_facts(&p.s("tab")?, p.os("ask").as_deref())
                .await
        }),
        "sessionOpeners" => now(ctx.session_openers()),
        "remoteOpenedTabs" => later(async move { ctx.remote_opened_tabs().await }),
        "windowSessionFiles" => now(ctx.window_session_files()),
        "tabInventory" => now(ctx.tab_inventory()),
        "memoryTabs" => later(async move { ctx.memory_tabs().await }),
        "workspaceDirs" => later(async move { ctx.workspace_dirs().await }),
        "restartOnNewOmp" => later(async move { Ok(Value::from(ctx.restart_on_new_omp().await?)) }),
        "ompRestartIfWaiting" => later(async move {
            ctx.schedule_omp_restart(&p.s("tab")?);
            Ok(Value::Null)
        }),
        "applyExtensionUpdate" => {
            later(async move { Ok(Value::from(ctx.apply_extension_update(&p.v("plan")).await?)) })
        }
        "tabLayoutForWindow" => later(async move { ctx.tab_layout_for_window(p.i("win")?).await }),
        "desktopLayoutsToSave" => later(async move { ctx.desktop_layouts_to_save(p.0).await }),
        "restoreLayout" => later(async move {
            Ok(Value::from(
                ctx.restore_layout(p.i("win")?, &p.v("layout")).await?,
            ))
        }),
        "remoteHandle" => {
            ctx.with(|pool| {
                if let Some(entry) = pool.entry_mut(p.0["tab"].as_str().unwrap_or_default()) {
                    if let Some(handle) = p.0["handle"].as_u64() {
                        if let Some(tx) = &entry.remote_handle {
                            tx.send_replace(Some(handle));
                        }
                    } else {
                        entry.remote_handle = None;
                    }
                }
            });
            Outcome::done()
        }
        "seed" => {
            ctx.seed(p.v("tabs").as_array().map_or(&[][..], Vec::as_slice));
            Outcome::done()
        }
        "disposeAll" => later(async move { done(ctx.dispose_all().await) }),
        other => Outcome::fault("no_method", format!("The pool has no method {other}")),
    }
}

fn token(p: &P) -> R<u64> {
    p.oi("token")
        .and_then(|token| u64::try_from(token).ok())
        .ok_or_else(|| Fault::new("invalid_params", "`token` is not a number"))
}

fn view(p: &P) -> R<u64> {
    p.oi("view")
        .and_then(|view| u64::try_from(view).ok())
        .ok_or_else(|| Fault::new("invalid_params", "`view` is not a number"))
}
