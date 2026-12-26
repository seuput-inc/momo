//! One desktop AgentControl service. Its observations are built on the hub thread,
//! including the verified lane id that the CLI and native tool resolver require.
use super::{
    DESKTOP, ctx_of, no_desktop,
    peer::away,
    state::{Ctx, R},
};
use crate::agentctl::{
    runtime,
    service::{self, desktop, types::ToolOutcome},
};
use crate::server::Events;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

mod callbacks;
mod stored;
#[cfg(test)]
pub(super) use stored::LISTED;

pub(super) use stored::profile;

pub(super) async fn stored_sessions(ctx: &Ctx) -> R<Value> {
    stored::list(ctx, &Value::Null).await
}

pub(super) async fn stored_folders(ctx: &Ctx) -> R<Vec<String>> {
    let rows = stored_sessions(ctx).await?;
    rows.as_array()
        .ok_or_else(no_desktop)?
        .iter()
        .map(|row| {
            row["cwd"]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(no_desktop)
        })
        .collect()
}

/// A paired computer's merge or removal of a worker's checkout here, by the rules of this computer's own.
pub(crate) async fn worker_worktree(method: &'static str, args: Value) -> R<Value> {
    on_pool(Some(DESKTOP), move |ctx| {
        Box::pin(async move {
            callbacks::worker_worktree(&ctx.ok_or_else(no_desktop)?, method, &args).await
        })
    })
    .await?
}

/// A worktree a paired computer makes of its own project, for the page's new task there.
pub(crate) async fn worktree_on(device: &str, request: Value) -> R<Value> {
    callbacks::git_there(device, "host.git.create", request).await
}

pub(crate) async fn discard_item_tree(tree: Value) -> R<Value> {
    on_pool(Some(DESKTOP), move |ctx| {
        Box::pin(async move { callbacks::discard(&ctx.ok_or_else(no_desktop)?, &tree).await })
    })
    .await?
}
pub(super) use callbacks::command;
#[cfg(test)]
pub(crate) use callbacks::invoke as test_invoke;
#[cfg(test)]
pub(crate) use callbacks::test_hosted_caller;

pub(super) static IPC: std::sync::LazyLock<crate::server::Registry> =
    std::sync::LazyLock::new(|| {
        let mut registry = crate::server::Registry::default();
        crate::ipc::register(&mut registry);
        crate::web::uploads::register(&mut registry);
        registry
    });
pub(super) use desktop::PORT;

pub(super) async fn open(events: &Events, profile: &Path, builtin: std::path::PathBuf) -> R<()> {
    let initial = json!({"prefsFile":profile.join("prefs.json")});
    desktop::open(events, profile, &initial, callbacks::invoke)?;
    let owner = profile.to_owned();
    let control = service::instance(PORT)?;
    control
        .host
        .set_bot_folder_claim(callbacks::claim_bot_folders);
    control.set_builtin_packs(move || super::desktop_launch::builtin_skill_dirs(&builtin, &owner));
    crate::control::desktop::start(events, profile).await;
    Ok(())
}

/// The page route has already admitted the owning window. It can only ask for the
/// calling tab's review. Its arguments never select a different session.
pub(super) async fn page(tab: &str, command: &Value) -> R<Value> {
    let ctx = ctx_of(DESKTOP).ok_or_else(no_desktop)?;
    if !ctx.with(|p| {
        p.entry(tab)
            .is_some_and(|e| e.device.is_none() && !e.hosted_view)
    }) {
        return Err(no_desktop());
    }
    refresh(&ctx).await?;
    let rt = runtime::runtime_of(PORT)?;
    let result = match command["type"].as_str() {
        Some("agent_control_review") if command["live"] == true => {
            rt.live_review(tab).await;
            Ok(Value::Null)
        }
        Some("agent_control_review") => rt.review(tab).await,
        Some("agent_control_family_edits") => rt.family_edits(tab, command["since"].as_f64()).await,
        _ => return Err(no_desktop()),
    };
    let mut response =
        json!({"type":"response","command":command["type"],"success":result.is_ok()});
    if let Some(id) = command.get("id") {
        response["id"] = id.clone();
    }
    match result {
        Ok(data) => response["data"] = data,
        Err(failure) => {
            response["error"] = json!(failure.message());
            response["code"] = json!(format!(
                "{}_failed",
                command["type"].as_str().unwrap_or_default()
            ));
        }
    }
    Ok(response)
}

pub(super) fn host_tools() -> Value {
    desktop::host_tools(service::instance(PORT).is_ok_and(|control| control.host.state().enabled))
}

pub(super) fn control_env() -> Value {
    let name = if cfg!(windows) { "momo.exe" } else { "momo" };
    let cli = std::env::current_exe()
        .map(|exe| exe.with_file_name(name).to_string_lossy().into_owned())
        .unwrap_or_else(|_| name.to_owned());
    json!(crate::control::spawn_env(cli))
}

/// A sign-in prompt cannot be answered through another tab's tools.
fn questions(group: &Value, tab: &str) -> Vec<Value> {
    group["asks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|ask| ask["tabId"] == tab && ask.get("signIn").is_none())
        .filter_map(|ask| {
            let request = &ask["request"];
            let id = request["id"].as_str()?;
            // A future stock card may add fields or use a different question layout.
            serde_json::from_value::<service::types::UiRequest>(request.clone()).ok()?;
            Some(json!({"id":id,"request":request}))
        })
        .collect()
}

// Tab ids change on relaunch. Resolve the saved parent on its own device each
// time, even when the worker restored before the parent or in another window.
pub(super) fn opener<'a>(
    pool: &'a super::state::Pool,
    entry: &'a super::state::Entry,
) -> Option<&'a str> {
    let explicit = entry.opened_by.as_deref().filter(|id| *id != entry.tab_id);
    if explicit.is_some_and(|id| pool.entry(id).is_some()) {
        return explicit;
    }
    entry
        .opened_by_session
        .as_deref()
        .and_then(|path| pool.owner_entry(entry.opened_by_device.as_deref(), path))
        .filter(|parent| parent.tab_id != entry.tab_id && !parent.hosted_view)
        .map(|parent| parent.tab_id.as_str())
        .or(explicit)
}

/// Read ownership from the entry, never from the launcher, page, or tool arguments.
async fn snapshot(ctx: &Ctx) -> R<Value> {
    snapshot_with(
        ctx,
        crate::hub::desktop::bots::control_devices(),
        crate::remote::devices::client::session_summaries,
    )
    .await
}

fn control_status(row: &mut Value) {
    if row["status"] == "awaiting_connection" {
        row["status"] = json!("waiting");
    }
}

async fn snapshot_with(
    ctx: &Ctx,
    devices: Vec<Value>,
    remote_summaries: impl Fn(&str) -> Value,
) -> R<Value> {
    let groups = ctx.control_tabs().await?;
    let sources = ctx.summary_sources();
    let asks: std::collections::HashMap<_, _> = sources
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|source| Some((source["tabId"].as_str()?, source["ask"].as_str()?)))
        .collect();
    let prefs = ctx
        .with(|pool| pool.desktop.as_ref().map(|d| d.inputs["prefs"].clone()))
        .ok_or_else(no_desktop)?;
    let mut observed = Vec::new();
    let mut local = Vec::new();
    let mut outside = None;
    for group in groups.as_array().into_iter().flatten() {
        let Some(win) = group["win"].as_i64() else {
            continue;
        };
        if win > 0 {
            outside.get_or_insert_with(|| win.to_string());
        }
        for row in group["tabs"].as_array().into_iter().flatten() {
            let Some(id) = row["tabId"].as_str() else {
                continue;
            };
            let Some((mut entry, setup_pending)) = ctx.with(|pool| {
                let e = pool.entry(id)?;
                if e.win_id != win {
                    return None;
                }
                if e.device.is_none() && !e.hosted_view && e.session_file.is_some() {
                    let mut facts = Ctx::summary_facts_with(
                        pool, e, asks.get(id).copied(), row["cwd"].as_str().unwrap_or_default()
                    );
                    control_status(&mut facts);
                    local.push(facts);
                }
                let handle = e.resume_handle.as_ref().filter(|h| {
                    Some(h.backend) == e.backend
                        && e.session_file.as_deref() == Some(h.native_id.as_str())
                });
                let status = e.status_payload().unwrap_or_default();
                let omp = e.page.lane.as_deref().and_then(super::page::stock_process);
                Some((
                    json!({"window":win.to_string(),"opener":opener(pool, e), "prompted":e.prompted!=0,
                    "laneTab":e.page.lane,"sessionGeneration":e.session_generation,"viewing":e.hosted_view,"nativeHandle":handle,
                    "sessionHeld":status["sessionHeld"] == true,"reconnecting":status["reconnecting"] == true,
                    "processTag":e.process_tag,"ompPid":omp.map(|(pid, _)| pid),
                    "parentKnown":e.opened_by.is_some() && e.agent_opened}),
                    e.worker_setup.is_some(),
                ))
            }) else {
                continue;
            };
            // Nothing in the host pool has a page to answer a close: a paired device's tab, the chat a device keeps
            // here and every worker that chat opened. A window's close request reached nobody, so a finished worker
            // of a hosted bot chat stayed open for good (#635). Use core release and check for viewers there.
            if win == super::peer::HOST {
                entry["webEdits"] = json!("unreported");
            } else if win < 0 {
                // A paired page may have no socket to be asked over: the core releases its tab too, unless one of its
                // live connections named unsaved Files edits there.
                let edits = crate::web::router::window_of(win)
                    .map_or("unreported", |(host, device)| {
                        crate::web::router::file_edits(host, &device, id).as_str()
                    });
                entry["webEdits"] = json!(edits);
            }
            if row["shared"] == true && row["device"].is_string() {
                entry["viewing"] = json!(true);
            }
            let mut row = row.clone();
            if setup_pending {
                row["setupPending"] = true.into();
            }
            if let Some(control) = row.as_object_mut().and_then(|o| o.remove("control")) {
                for k in ["facts", "formerIds", "hasDraft", "sessionMoved"] {
                    row[k] = control[k].clone();
                }
            }
            control_status(&mut row);
            if let Some(device) = row["device"].as_str().filter(|s| !s.is_empty())
                && let Some(host) = devices.iter().find(|d| d["id"] == device)
            {
                entry["deviceName"] = host["name"].clone();
            }
            entry["row"] = row;
            entry["asks"] = json!(questions(group, id));
            observed.push(entry);
        }
    }
    let file = prefs.as_str().ok_or_else(no_desktop)?;
    let labels = crate::prefs::ipc::ui_language(stored::profile(ctx)?)
        .await
        .unwrap_or("en");
    let korean = labels == "ko";
    use super::LABELS;
    let texts = Value::Object(
        LABELS
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(key, values)| {
                Some((
                    key.strip_prefix("agentControl.")?.to_owned(),
                    values.get(labels)?.clone(),
                ))
            })
            .collect(),
    );
    let mut summaries = serde_json::Map::new();
    summaries.insert(String::new(), Value::Array(local));
    let mut schedules = vec![""];
    for device in &devices {
        let Some(id) = device["id"]
            .as_str()
            .filter(|id| !id.is_empty() && device["state"] == "online")
        else {
            continue;
        };
        // Scheduling goes through the paired command and its host-side permission
        // check. A legacy host can refuse it, never redirect it here.
        schedules.push(id);
        let mut snapshot = remote_summaries(id);
        if let Some(rows) = snapshot["sessions"].as_array_mut() {
            for row in rows.iter_mut() {
                control_status(row);
            }
            // A malformed host copy is unknown. Treating it as an empty
            // list could mark a held session idle, and aborting here would
            // discard every other computer's state.
            if let Ok(known) = serde_json::from_value::<Vec<service::types::SessionSummary>>(
                Value::Array(std::mem::take(rows)),
            ) {
                summaries.insert(id.to_owned(), json!(known));
            }
        }
    }
    let closed = stored::children(crate::prefs::get(file, stored::CLOSED)?.as_ref());
    Ok(
        json!({"prefsFile":prefs,"observed":observed,"outsideCallers":crate::control::desktop::outside(),
        "devices":devices,
        "outsideWindow":outside,"app":{"korean":korean},"scheduleDevices":schedules,"summaries":summaries,"texts":texts,"closedChildren":closed}),
    )
}

pub(super) async fn refresh(ctx: &Ctx) -> R<()> {
    static REVISION: AtomicU64 = AtomicU64::new(1);
    let seq = REVISION.fetch_add(1, Ordering::Relaxed);
    desktop::publish(seq, snapshot(ctx).await?).await
}

/// A person typed this turn in a window: whoever waits on the tab hears it, the cleanups its agent was refused are
/// listed to it, and a bot's Slack thread chat posts the words to its thread. Nothing here holds the turn back.
pub(super) fn typed(id: u64, item: &Value) {
    if id != DESKTOP {
        return;
    }
    let item = item.clone();
    super::spawn(async move {
        let Some(tab) = item["tab"].as_str() else {
            return;
        };
        if let Ok(control) = service::instance(PORT) {
            // The delivery runs on: the turn does not wait for it.
            drop(control.person_typed(tab));
        }
        // The control tools never close a session a person wrote to.
        if let Some(ctx) = ctx_of(DESKTOP) {
            let _ = refresh(&ctx).await;
        }
        let text = item["command"]["message"].as_str().unwrap_or_default();
        // A paired host's tab names no session: its bots post from that computer.
        if let Some(session) = item["session"].as_str().filter(|_| !text.is_empty()) {
            crate::hub::desktop::mirror_typed(session, text).await;
        }
    });
}

/// Never borrow the pool in the synchronous part of a push. The writer can still hold it.
pub(super) fn push(id: u64, item: &Value) {
    if id != DESKTOP
        || !matches!(
            item["k"].as_str(),
            Some("announce" | "sessionFile" | "acquired" | "opener" | "released")
        )
    {
        return;
    }
    // Register the pool's own observation before a reconnect or close can
    // remove the only live association. The peer's request cannot set it.
    if item["k"] == "sessionFile"
        && let Some(file) = item["file"].as_str()
        && !crate::agent::journal::is_pending_native_id(file)
        && let Some((peer, tab)) = item["tab"]
            .as_str()
            .and_then(super::peer::item::managed_owner)
        && let Ok(control) = service::instance(PORT)
        && let Err(error) = control.observe_peer_session(&peer, &tab, file)
    {
        eprintln!(
            "[paired-item] could not record the worker session: {}",
            error.message()
        );
    }
    let mut activity = item["activity"].clone();
    super::spawn(async move {
        let Some(ctx) = ctx_of(DESKTOP) else { return };
        let fresh = refresh(&ctx).await.is_ok();
        if activity["type"] == "askHeld" {
            route_held(&ctx, &activity).await;
            return;
        }
        if !fresh {
            return;
        }
        if let Some(tab) = activity["tabId"].as_str().map(str::to_owned)
            && let Ok(runtime) = runtime::runtime_of(PORT)
            && let Ok(service) = service::instance(PORT)
        {
            if let Some(parent) = service.host.state().parent_of(&tab) {
                activity["parent"] = json!(parent);
            }
            crate::control::desktop::activity(&activity);
            if let Ok(parsed) = serde_json::from_value(activity) {
                runtime.activity(parsed);
            }
        }
    });
}

/// A question of a run another session started (`askHeld`) waits off every window until agentctl says whose it is: the
/// bot whose chat sent that message holds it, or the owner gets it as any other ask. No decision (agentctl down, a
/// failure) is the owner's too: a held question nobody was told of would keep its session waiting without end.
async fn route_held(ctx: &Ctx, activity: &Value) {
    let (Some(tab), Some(request)) = (activity["tabId"].as_str(), activity["requestId"].as_str())
    else {
        return;
    };
    let origin = serde_json::from_value(activity["origin"].clone()).unwrap_or_default();
    let chat = runtime::held_ask_chat(PORT, tab, request, &origin)
        .await
        .unwrap_or_default();
    if let Err(error) = ctx.route_ask(tab, request, chat, false).await {
        eprintln!(
            "[agent-control] could not route a question: {}",
            error.message
        );
    }
}

// Desktop callbacks run as separate hub jobs. Keep the calling lane's
// cancellation identity out of tool arguments, including nested reports.
async fn on_pool<T: Send + 'static>(
    id: Option<u64>,
    work: impl FnOnce(Option<Ctx>) -> std::pin::Pin<Box<dyn Future<Output = T>>> + Send + 'static,
) -> R<T> {
    let caller = away::HOST_CALL.try_with(Clone::clone).ok();
    super::on_pool(id, move |ctx| {
        let task = work(ctx);
        match caller {
            Some(call) => Box::pin(away::HOST_CALL.scope(call, task)),
            None => task,
        }
    })
    .await
}

#[tokio::test]
async fn cancelled_during_lane_lookup_never_dispatches() {
    let (_profile, ctx) = super::desktop_resume::test_desktop();
    ctx.with(|p| p.entry_mut("held").unwrap().page.lane = Some("lane".into()));
    let mut dispatched = false;
    let lookup = away::host_task("held", "one", async {
        tokio::task::yield_now().await;
        dispatched = true;
    });
    let cancel = async {
        super::desktop_events::frame(
            &ctx,
            "held",
            "lane",
            &json!({}),
            &json!({"type":"host_tool_cancel","id":"cancel-request","targetId":"one"}),
        );
    };
    tokio::join!(biased; lookup, cancel);
    assert!(!dispatched);
}

pub(super) fn host_call(ctx: &Ctx, tab: &str, lane: &str, data: &Value, frame: &Value) {
    let Some(spawn) = data["laneSpawn"].as_u64() else {
        return;
    };
    let Some((sender, session)) = ctx.with(|pool| {
        let entry = pool.entry(tab).filter(|e| {
            e.page.lane.as_deref() == Some(lane) && e.device.is_none() && !e.hosted_view
        })?;
        Some((entry.local_lane.clone()?, entry.session_file.clone()))
    }) else {
        return;
    };
    let Some(id) = frame["id"].as_str().filter(|id| !id.is_empty()) else {
        return;
    };
    let trusted_bot = data["botCallSpawn"].as_u64() == Some(spawn);
    let caller = tab.to_owned();
    let ctx = ctx.clone();
    let request = frame.clone();
    // A tool may wait for a second frame (or a person's reply). Never block the lane reader.
    super::spawn(away::host_task(tab, id, async move {
        let tab = caller;
        if sender.local_spawn().await != Some(spawn) {
            return;
        }
        let id = request["id"].as_str().unwrap_or_default();
        let name = request["toolName"].as_str().unwrap_or_default();
        let args = request["arguments"].clone();
        let result = async {
            // The bridge can revoke a previously bound bot at any time. Only the
            // lane's private witness and its still-live spawn confer provenance.
            let local_session = if trusted_bot && sender.recheck_bot(spawn).await.is_some() {
                session.clone()
            } else {
                None
            };
            refresh(&ctx).await?;
            let ctl = service::instance(PORT)?;
            if sender.local_spawn().await != Some(spawn) {
                return Err(no_desktop());
            }
            if matches!(name, "gui_terminal_read" | "gui_visualize") {
                away::begin_execution();
                return match session.as_deref() {
                    Some(session) => {
                        Ok(ctl.gui_tool_call(&tab, session, name, args, Some(id)).await)
                    }
                    None => callbacks::gui(&tab, name, args).await,
                };
            }
            away::run(
                &ctx,
                &ctl,
                &tab,
                name,
                args,
                service::CallId {
                    id: id.into(),
                    resent: false,
                    local_session,
                },
            )
            .await
        }
        .await
        .unwrap_or_else(|e| ToolOutcome {
            text: e.message,
            is_error: true,
        });
        let response = json!({"type":"host_tool_result","id":id,"result":{"content":[{"type":"text","text":result.text}]},"isError":result.is_error});
        if !away::cancelled()
            && sender.side_channel(response, spawn).await.is_ok()
            && let Ok(rt) = runtime::runtime_of(PORT)
        {
            rt.acknowledge(id);
            rt.push_review(&tab);
            rt.sweep_soon(&tab);
        }
    }));
}

#[test]
fn control_tools_never_see_sign_in_or_another_tabs_card() {
    let group = json!({"asks":[{"tabId":"x","request":{"id":"a","method":"confirm"}},{"tabId":"x","signIn":{},"request":{"id":"s","method":"input"}},{"tabId":"y","request":{"id":"z","method":"form"}}]});
    assert_eq!(
        questions(&group, "x"),
        vec![json!({"id":"a","request":{"id":"a","method":"confirm"}})]
    );
}

#[tokio::test]
async fn desktop_snapshot_preserves_retry_timestamps_in_the_control_host() {
    let (profile, ctx) = super::desktop_resume::test_desktop();
    let prefs = profile.path().join("prefs.json");
    let closed = json!({"path":"done", "openedBySession":"parent", "closedAt":1234.5,
        "cost":0.125, "split":{"charged":0.1, "estimate":0.025}});
    crate::prefs::set(prefs.to_str().unwrap(), stored::CLOSED, json!([closed])).unwrap();
    ctx.with(|pool| {
        pool.desktop.as_mut().unwrap().inputs = json!({"prefs":prefs});
        let mut active =
            super::state::Entry::new(2, "active".into(), 6, "agent".into(), "ready".into());
        active.cwd = Some("/work".into());
        active.tracking.run.running = true;
        active.tracking.run.since = Some(1234);
        pool.entries.push(active);
    });
    // Turn resume emits f64 milliseconds. Exercise the same JSON text boundary as ports.push.
    for at in [1_800_000_000_000.0, 1_800_000_000_000.125] {
        let retry = json!({"at":at, "attempt":2, "limit":true});
        ctx.set_scheduled_retry("held", Some(retry)).await.unwrap();
        let wire = snapshot(&ctx).await.unwrap().to_string();
        let state: service::host::HostState = serde_json::from_str(&wire).unwrap();
        assert_eq!(state.tabs.len(), 2);
        assert_eq!(state.tabs[0].tab_id, "held");
        assert_eq!(state.tabs[1].busy_since, Some(1234.0));
        let child = &state.closed_children[0];
        assert_eq!(child.closed_at, 1234.5);
        assert_eq!(child.cost, Some(0.125));
        assert_eq!(json!(child.split), closed["split"]);
        let scheduled = state.tabs[0].scheduled_retry.as_ref().unwrap();
        assert_eq!(scheduled.at, at);
        assert_eq!(scheduled.attempt, 2);
        assert!(scheduled.limit);
    }
}

/// A question held for agentctl always gets a decision: with no bot to take it, the owner's windows show it.
#[tokio::test]
async fn a_held_question_no_bot_takes_goes_to_the_owner() {
    use super::state::{Kinds, Routed};
    let (_dir, ctx) = super::desktop_resume::test_desktop();
    let request = json!({"type":"extension_ui_request","id":"q","method":"ask","questions":[]});
    ctx.with(|p| {
        let seq = p.entry("held").unwrap().seq;
        let kinds = Kinds::of(&json!({"blocking":true}));
        Ctx::hold_request(p, seq, &request, kinds, &Value::Null, None);
        p.routed.insert("q".into(), Routed::Deciding);
    });
    push(
        DESKTOP,
        &json!({"k":"announce","activity":{"type":"askHeld","tabId":"held","requestId":"q",
        "origin":{"session":"gone","mark":null}}}),
    );
    for _ in 0..50 {
        crate::hub::run_here();
        tokio::task::yield_now().await;
    }
    assert!(ctx.with(|p| !p.routed.contains_key("q")));
}

#[tokio::test]
async fn restored_worker_reports_to_the_current_owner_of_the_saved_home() {
    use super::state::Entry;
    let (_dir, ctx) = super::desktop_resume::test_desktop();
    let mut worker = Entry::new(1, "worker".into(), 1, "agent".into(), "ready".into());
    worker.opened_by_session = Some("home-session".into());
    ctx.with(|p| {
        assert_eq!(opener(p, &worker), None);
        p.entries.push(Entry::new(
            2,
            "new-home-tab".into(),
            2,
            "agent".into(),
            "ready".into(),
        ));
    });
    ctx.register_session_file("new-home-tab", "home-session")
        .await
        .unwrap();
    ctx.with(|p| {
        assert_eq!(opener(p, &worker), Some("new-home-tab"));
        worker.opened_by = Some("retired-tab".into());
        assert_eq!(opener(p, &worker), Some("new-home-tab"));
        worker.opened_by = None;
        worker.opened_by_device = Some("different-device".into());
        assert_eq!(opener(p, &worker), None);
        worker.opened_by = Some("explicit".into());
        assert_eq!(opener(p, &worker), Some("explicit"));
    });
}

/// A restored worker whose saved opener no tab holds is bound to the tab its bot's records place (agentctl's
/// `recover_openers`, `momo_report`): only its saved opener moves, so it stays a child the relaunch restored, a later
/// relaunch finds the opener again, and a worker with a live opener or the opener's own session is left alone.
#[tokio::test]
async fn a_restored_worker_is_bound_back_by_its_opener_s_session_only() {
    use super::state::Entry;
    let (_dir, ctx) = super::desktop_resume::test_desktop();
    ctx.with(|p| {
        for (seq, id, win) in [(2, "worker", 7), (3, "pinned", 7), (4, "live", 8)] {
            let mut entry = Entry::new(seq, id.into(), win, "agent".into(), "ready".into());
            entry.agent_opened = true;
            entry.opened_by_session = Some("/s/bot.jsonl".into());
            p.entries.push(entry);
        }
        p.entry_mut("pinned").unwrap().opened_by = Some("live".into());
    });
    ctx.register_session_file("held", "/s/bot-next.jsonl")
        .await
        .unwrap();
    let opener_of = |id: &str| {
        ctx.with(|pool| {
            let pool: &super::state::Pool = pool;
            opener(pool, pool.entry(id).unwrap()).map(str::to_owned)
        })
    };
    assert_eq!(
        opener_of("worker"),
        None,
        "its saved opener names a gone session"
    );

    ctx.rebind_tab_opener("worker", "held").await.unwrap();
    assert_eq!(opener_of("worker").as_deref(), Some("held"));
    ctx.with(|p| {
        let worker = p.entry("worker").unwrap();
        assert_eq!(
            worker.opened_by_session.as_deref(),
            Some("/s/bot-next.jsonl")
        );
        assert!(
            worker.opened_by.is_none(),
            "still a tab the relaunch restored"
        );
        let mut descriptor = serde_json::Map::new();
        worker.save_bindings(&mut descriptor, 4);
        assert_eq!(descriptor["openedBy"], "/s/bot-next.jsonl");
    });

    // A live opener wins, a tab is never its own opener, and the opener must hold a saved session.
    ctx.rebind_tab_opener("pinned", "held").await.unwrap();
    ctx.rebind_tab_opener("held", "held").await.unwrap();
    ctx.rebind_tab_opener("live", "worker").await.unwrap();
    ctx.with(|p| {
        assert_eq!(
            p.entry("pinned").unwrap().opened_by_session.as_deref(),
            Some("/s/bot.jsonl")
        );
        assert!(p.entry("held").unwrap().opened_by_session.is_none());
        assert_eq!(
            p.entry("live").unwrap().opened_by_session.as_deref(),
            Some("/s/bot.jsonl")
        );
    });
}

#[cfg(test)]
#[tokio::test]
async fn paired_snapshot_uses_the_owner_name_online_schedules_and_only_known_summaries() {
    let (profile, ctx) = super::desktop_resume::test_desktop();
    ctx.with(|p| {
        p.desktop.as_mut().unwrap().inputs = json!({"prefs":profile.path().join("prefs.json")});
        p.entries[0].device = Some("b".into());
    });
    let devices = vec![
        json!({"id":"b","name":"PC-B","state":"online"}),
        json!({"id":"other","name":"Other","state":"online"}),
        json!({"id":"old","name":"Old","state":"online"}),
        json!({"id":"invalid","name":"Invalid","state":"online"}),
        json!({"id":"away","name":"Away","state":"offline"}),
    ];
    let wire = snapshot_with(&ctx, devices, |device| match device {
        "b" => json!({"sessions":[{"sessionPath":"/a","status":"ready"}]}),
        "other" => json!({"sessions":[{"sessionPath":"/a","status":"running"},{"sessionPath":"/w","status":"awaiting_connection"}]}),
        "invalid" => json!({"sessions":[{"sessionPath":"/a"}]}),
        "old" => Value::Null,
        _ => panic!("must not consult an offline host"),
    })
    .await
    .unwrap();
    let state: service::host::HostState = serde_json::from_value(wire).unwrap();
    assert_eq!(state.tabs[0].device_name.as_deref(), Some("PC-B"));
    assert!(state.has_schedules(None) && state.has_schedules(Some("b")));
    assert!(!state.has_schedules(Some("away")) && !state.has_schedules(Some("unpaired")));
    assert!(!state.summaries_known(Some("away")) && !state.summaries_known(Some("old")));
    assert!(!state.summaries_known(Some("invalid")));
    assert_eq!(state.summaries(Some("b"))[0].status.as_str(), "ready");
    assert_eq!(state.summaries(Some("other"))[0].status.as_str(), "running");
    assert_eq!(state.summaries(Some("other"))[1].status.as_str(), "waiting");
}

/// The control side reads a worker's ports and builds, and confirms its end, by the tag its processes carry.
#[cfg(test)]
#[tokio::test]
async fn a_worker_is_ended_only_as_the_tab_its_processes_belong_to() {
    let (profile, ctx) = super::desktop_resume::test_desktop();
    let lane = "end-worker";
    ctx.name_lane("held", Some(lane.into()));
    super::page::test_stock_process(lane, 4711, 1);
    ctx.with(|p| {
        p.desktop.as_mut().unwrap().inputs = json!({"prefs":profile.path().join("prefs.json")});
        let entry = p.entry_mut("held").unwrap();
        entry.process_tag = Some("tag".into());
        entry.session_file = Some("/s/worker.jsonl".into());
    });
    let wire = snapshot_with(&ctx, vec![], |_| Value::Null).await.unwrap();
    let state: service::host::HostState = serde_json::from_value(wire).unwrap();
    let tab = state.tabs.iter().find(|t| t.tab_id == "held").unwrap();
    assert_eq!(tab.process_tag.as_deref(), Some("tag"));
    assert_eq!(tab.omp_pid, Some(4711));
    assert!(!tab.reconnecting);

    for (lane, tag, session, ended) in [
        (lane, "tag", json!("/s/worker.jsonl"), true),
        (lane, "tag", Value::Null, true),
        (lane, "tag", json!("/s/next.jsonl"), false),
        (lane, "other", Value::Null, false),
        ("next-lane", "tag", Value::Null, false),
    ] {
        let args = json!({"tab":"held","lane":lane,"tag":tag,"session":session});
        let answer = callbacks::dispatch(&ctx, "endWorkerProcesses", &args).await;
        assert_eq!(answer.unwrap(), json!(ended), "{args}");
    }
    ctx.name_lane("held", None);
}

/// A device that joins a turn already running is told how long it has run, with no page event since it began: the
/// clock the pool kept from that event read a silent turn as just started on the device.
#[tokio::test]
async fn a_device_that_joins_a_silent_turn_hears_its_real_age() {
    let (_dir, ctx) = super::desktop_resume::test_desktop();
    let began = momo_base::clock::now_ms() as i64 - 20_000;
    ctx.with(|p| {
        p.now = began;
        let run = &mut p.entry_mut("held").unwrap().tracking.run;
        run.running = true;
        run.turn = true;
        run.since = Some(began);
    });
    let run = ctx.device_snapshot("held")["run"].clone();
    assert!(run["elapsedMs"].as_i64().unwrap() >= 20_000, "{run}");
}

/// The boards read the closed children again on `prefs:changed` only: a child closed without it never moved to "now".
#[tokio::test]
async fn a_recorded_close_tells_every_window_to_read_the_list_again() {
    let _guard = crate::ipc::TEST_LOCK.lock().await;
    let (profile, ctx) = super::desktop_resume::test_desktop();
    let prefs = profile.path().join("prefs.json");
    ctx.with(|p| p.desktop.as_mut().unwrap().inputs = json!({"prefs":prefs}));
    let (shell, _shell, mut windows) = crate::server::Events::capture();
    momo_base::ipc::pages::attach(shell);
    let child = json!({"path":"/s/done.jsonl", "openedBySession":"parent", "closedAt":1.0});
    stored::record(&ctx, &json!({"child":child})).unwrap();
    let mut heard = Vec::new();
    while let Ok(push) = windows.try_recv() {
        let frame: Value = serde_json::from_slice(push.parts().0).unwrap();
        heard.push(frame["data"].clone());
    }
    assert_eq!(
        heard,
        [json!({"channel":"prefs:changed","data":{"key":stored::CLOSED}})]
    );
}

/// A paired page away from its socket hears no close request, so the core releases its tab itself.
#[tokio::test]
async fn a_tab_of_a_page_that_is_away_is_released_by_the_core() {
    const WIN: i64 = -7_041;
    let (profile, ctx) = super::desktop_resume::test_desktop();
    let prefs = profile.path().join("prefs.json");
    ctx.with(|p| {
        p.desktop.as_mut().unwrap().inputs = json!({"prefs":prefs});
        p.windows.entry(WIN).or_default();
        let seq = p.next_seq();
        let mut child =
            super::state::Entry::new(seq, "child".into(), WIN, "agent".into(), "ready".into());
        child.cwd = Some("/work".into());
        p.entries.push(child);
    });
    let state = snapshot(&ctx).await.unwrap();
    let rows = state["observed"].as_array().unwrap();
    let row = |tab: &str| rows.iter().find(|v| v["row"]["tabId"] == tab).unwrap();
    assert_eq!(row("child")["webEdits"], "unreported");
    // A desktop window closes its own tab when asked.
    assert!(row("held")["webEdits"].is_null());
    let args = json!({"tabId":"child", "callerTabId":"held"});
    assert_eq!(
        callbacks::dispatch(&ctx, "release", &args).await.unwrap(),
        true
    );
    assert!(ctx.with(|p| p.entry("child").is_none() && p.entry("held").is_some()));
}
