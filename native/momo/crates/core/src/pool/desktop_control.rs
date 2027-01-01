//! One desktop AgentControl service. Its observations are built on the hub thread,
//! including the verified lane id that the CLI and native tool resolver require.
use super::{
    DESKTOP, ctx_of, no_desktop,
    peer::away,
    state::{Ctx, Entry, Pool, R},
};
use crate::agentctl::{
    runtime,
    service::{self, desktop, types::ToolOutcome},
};
use crate::server::Events;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

mod callbacks;
#[cfg(test)]
mod home_tests;
mod stored;
#[cfg(test)]
pub(super) use stored::LISTED;

pub(crate) use stored::cleanup_catalog;
pub(super) use stored::profile;

pub(super) async fn stored_sessions(ctx: &Ctx) -> R<Value> {
    stored::for_cleanup(ctx).await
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

pub(super) async fn open(
    events: &Events,
    profile: &Path,
    builtin: std::path::PathBuf,
    lane_runtime: &tokio::runtime::Handle,
) -> R<()> {
    let initial = json!({"prefsFile":profile.join("prefs.json")});
    desktop::open(events, profile, &initial, callbacks::invoke)?;
    let owner = profile.to_owned();
    let control = service::instance(PORT)?;
    control.set_home_window_check(callbacks::home_window(owner.clone()));
    control
        .host
        .set_bot_folder_claim(callbacks::claim_bot_folders);
    control.set_builtin_packs(move || super::desktop_launch::builtin_skill_dirs(&builtin, &owner));
    // Bind and poll on the server runtime. A busy single-threaded hub must not prevent
    // the next pipe instance from being created or another caller from authenticating.
    crate::control::desktop::start(events, profile, lane_runtime).await;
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
fn questions(asks: Value) -> HashMap<String, Vec<Value>> {
    let mut by_tab = HashMap::<String, Vec<Value>>::new();
    let Value::Array(asks) = asks else {
        return by_tab;
    };
    for mut ask in asks {
        if ask.get("signIn").is_some() {
            continue;
        }
        let Some(tab) = ask["tabId"].as_str() else {
            continue;
        };
        let request = &ask["request"];
        let Some(id) = request["id"].as_str() else {
            continue;
        };
        // A future stock card may add fields or use a different question layout.
        if service::types::UiRequest::deserialize(request).is_err() {
            continue;
        }
        let tab = tab.to_owned();
        let mut item = json!({"id":id});
        item["request"] = ask["request"].take();
        by_tab.entry(tab).or_default().push(item);
    }
    by_tab
}

// Tab ids change on relaunch. Resolve the saved parent on its own device each
// time, even when the worker restored before the parent or in another window.
pub(super) fn opener<'a>(pool: &'a Pool, entry: &'a Entry) -> Option<&'a str> {
    opener_with(pool, entry, |tab| pool.entry(tab))
}

fn opener_with<'a>(
    pool: &'a Pool,
    entry: &'a Entry,
    lookup: impl Fn(&str) -> Option<&'a Entry>,
) -> Option<&'a str> {
    let explicit = entry.opened_by.as_deref().filter(|id| *id != entry.tab_id);
    if explicit.is_some_and(|id| lookup(id).is_some()) {
        return explicit;
    }
    entry
        .opened_by_session
        .as_deref()
        .and_then(|path| pool.find_owner(entry.opened_by_device.as_deref(), path))
        .and_then(|(_, owner)| lookup(&owner.tab_id))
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
    let windows = ctx.control_windows().await?;
    let names: HashMap<_, _> = devices
        .iter()
        .rev()
        .filter_map(|device| Some((device["id"].as_str()?, &device["name"])))
        .collect();
    let mut observed = Vec::new();
    let mut local = Vec::new();
    let mut outside = None;
    let prefs = ctx.with(|pool| {
        let prefs = pool.desktop.as_ref()?.inputs["prefs"].clone();
        let entries = pool.control_entries();
        let asks = pool.summary_requests(|tab| entries.get(tab).map(|e| e.seq));
        for window in windows {
            let win = window.win;
            if win > 0 {
                outside.get_or_insert_with(|| win.to_string());
            }
            let mut questions = questions(window.asks);
            for mut row in window.tabs {
                let Some(&e) = row["tabId"].as_str().and_then(|id| entries.get(id)) else {
                    continue;
                };
                if e.win_id != win {
                    continue;
                }
                let id = e.tab_id.as_str();
                if e.device.is_none() && !e.hosted_view && e.session_file.is_some() {
                    let ask = asks.get(&e.seq).map(|rows| Pool::summary_ask_kind(rows));
                    let cwd = row["cwd"].as_str().unwrap_or_default();
                    let mut facts = Ctx::summary_facts_with(pool, e, ask, cwd);
                    control_status(&mut facts);
                    local.push(facts);
                }
                let handle = e.resume_handle.as_ref().filter(|h| {
                    Some(h.backend) == e.backend
                        && e.session_file.as_deref() == Some(h.native_id.as_str())
                });
                let status = e.status_payload().unwrap_or_default();
                let omp = e.page.lane.as_deref().and_then(super::page::stock_process);
                let opener = opener_with(pool, e, |tab| entries.get(tab).copied());
                let mut entry = json!({"window":win.to_string(),"opener":opener, "prompted":e.prompted!=0,
                    "laneTab":e.page.lane,"sessionGeneration":e.session_generation,"viewing":e.hosted_view,"nativeHandle":handle,
                    "sessionHeld":status["sessionHeld"] == true,"reconnecting":status["reconnecting"] == true,
                    "processTag":e.process_tag,"ompPid":omp.map(|(pid, _)| pid),
                    "parentKnown":e.opened_by.is_some() && e.agent_opened});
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

                let fields = e.control_fields(&mut row, ctx.out.id() == DESKTOP);
                if e.worker_setup.is_some() {
                    row["setupPending"] = true.into();
                }
                row.as_object_mut().expect("tab status").extend(fields);
                control_status(&mut row);
                if let Some(device) = row["device"].as_str().filter(|s| !s.is_empty())
                    && let Some(name) = names.get(device)
                {
                    entry["deviceName"] = (*name).clone();
                }
                entry["row"] = row;
                entry["asks"] = Value::Array(questions.remove(id).unwrap_or_default());
                observed.push(entry);
            }
        }
        Some(prefs)
    }).ok_or_else(no_desktop)?;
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
    let mut state = json!({"prefsFile":prefs,"observed":null,"outsideCallers":crate::control::desktop::outside(),
        "devices":null,"outsideWindow":outside,"app":{"korean":korean},"scheduleDevices":schedules});
    state["observed"] = Value::Array(observed);
    state["devices"] = Value::Array(devices);
    state["summaries"] = Value::Object(summaries);
    state["texts"] = texts;
    state["closedChildren"] = json!(closed);
    Ok(state)
}

pub(super) async fn refresh(ctx: &Ctx) -> R<()> {
    static REVISION: AtomicU64 = AtomicU64::new(1);
    let seq = REVISION.fetch_add(1, Ordering::Relaxed);
    let state = snapshot(ctx).await?;
    service::instance(PORT)?.set_home_peers(super::peer::home_peers(ctx));
    desktop::publish(seq, state).await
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
    let released = item["k"] == "released" || activity["type"] == "idle";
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
        if released {
            super::desktop_gui::repository::merged::retry();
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
            if matches!(name, "gui_terminal_read" | "gui_visualize" | "gui_preview") {
                away::begin_execution();
                return match session.as_deref() {
                    Some(session) => {
                        Ok(ctl.gui_tool_call(&tab, session, name, args, Some(id)).await)
                    }
                    None if name == "gui_preview" => Err(no_desktop()),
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
    let asks = json!([
        {"tabId":"x","request":{"id":"a","method":"confirm"}},
        {"tabId":"x","signIn":{},"request":{"id":"s","method":"input"}},
        {"tabId":"x","request":{"id":"broken","options":[{}]}},
        {"tabId":"y","request":{"id":"z","method":"form"}}
    ]);
    assert_eq!(
        questions(asks)["x"],
        vec![json!({"id":"a","request":{"id":"a","method":"confirm"}})]
    );
}

#[tokio::test]
async fn control_snapshot_keeps_owner_order_and_routes_each_live_tab_once() {
    use super::state::{Kinds, Routed};
    let (profile, ctx) = super::desktop_resume::test_desktop_without_omp();
    let prefs = profile.path().join("prefs.json");
    crate::prefs::set(prefs.to_str().unwrap(), "agentControl", json!(false)).unwrap();
    crate::prefs::set(
        prefs.to_str().unwrap(),
        "sidebar.agentHidden",
        json!(["file-1"]),
    )
    .unwrap();
    ctx.with(|p| {
        let parent = &mut p.entries[0];
        parent.session_file = Some("parent".into());
        parent.checkout_peers.push("worker-1".into());
        p.own_session("parent".into(), "held".into(), 6);
        for i in 1..100 {
            let win = if i % 2 == 0 { 6 } else { 7 };
            let mut e = Entry::new(
                p.next_seq(),
                format!("worker-{i}"),
                win,
                "agent".into(),
                "ready".into(),
            );
            e.cwd = Some("/work".into());
            e.agent_opened = true;
            if win == 7 {
                e.viewers.push(6);
                e.opened_by_session = Some("parent".into());
            } else {
                e.opened_by = Some("held".into());
            }
            e.session_file = Some(format!("file-{i}"));
            e.former = Some(("file-1".into(), vec!["former".into()]));
            p.entries.push(e);
        }
        let seq = p.entry("worker-1").unwrap().seq;
        for id in ["q", "escalated", "approval"] {
            Ctx::hold_request(
                p,
                seq,
                &json!({"id":id,"method":"confirm"}),
                Kinds::of(&json!({"blocking":true,"approval":id=="approval"})),
                &Value::Null,
                None,
            );
        }
        p.routed
            .insert("escalated".into(), Routed::Escalated("held".into()));
    });
    ctx.note_draft("worker-1", 6, "set_next_prompt_draft", false);
    let snapshot = snapshot_with(&ctx, vec![], |_| unreachable!())
        .await
        .unwrap();
    assert_eq!(snapshot["observed"].as_array().unwrap().len(), 100);
    assert_eq!(snapshot["summaries"][""][0]["ask"], "input");
    assert_eq!(snapshot["summaries"][""][50]["ask"], "approval");
    let state: service::host::HostState = serde_json::from_value(snapshot).unwrap();
    assert_eq!(state.tabs[0].tab_id, "held");
    assert_eq!(state.tabs[49].tab_id, "worker-98");
    assert_eq!(state.checkout_peers("held"), ["worker-1"]);
    let first = &state.tabs[50];
    assert!(!state.enabled);
    assert_eq!(first.tab_id, "worker-1");
    assert!(first.hidden && !state.tabs[1].hidden);
    assert_eq!(state.window_of[&first.tab_id], "7");
    assert!(first.restored && first.drafting && first.looked);
    assert_eq!(first.former_ids, ["former"]);
    assert!(state.tabs[1].former_ids.is_empty());
    assert_eq!(first.asks.len(), 3);
    assert!(state.tabs[0].asks.is_empty());
    assert!(
        state.tabs[1..]
            .iter()
            .all(|tab| state.parent_of(&tab.tab_id) == Some("held"))
    );
    crate::prefs::flush(std::time::Duration::from_secs(2));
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
    // Turn resume emits f64 milliseconds. Both local values and the wire must preserve them.
    for at in [1_800_000_000_000.0, 1_800_000_000_000.125] {
        let retry = json!({"at":at, "attempt":2, "limit":true});
        ctx.set_scheduled_retry("held", Some(retry)).await.unwrap();
        let value = snapshot(&ctx).await.unwrap();
        let wire: service::host::HostState = serde_json::from_str(&value.to_string()).unwrap();
        let state: service::host::HostState = serde_json::from_value(value).unwrap();
        assert_eq!(wire.tabs, state.tabs);
        assert_eq!(wire.closed_children, state.closed_children);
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
    crate::prefs::flush(std::time::Duration::from_secs(2));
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
