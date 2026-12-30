//! Computer-to-computer views. A device gets an opaque reference to a local
//! pool entry, never a window selector, lane id or another device's rtab.
//! The pool owns process lifetime, file exclusivity, questions and run state.
pub(super) mod away;
pub(super) mod item;
#[cfg(test)]
pub(crate) use item::test_item_lane;
pub(crate) use item::{abort_item, item_link};
mod preview;
mod reports;
use super::{
    Ctx, DESKTOP, R, attachments, no_desktop, on_pool,
    windows::{Acquire, AcquireRefusal},
};
use crate::remote::{
    self,
    devices::{
        routes::{PeerReply, WireRequest},
        tab::LinkError,
    },
};
use crate::server::{Events, Fault, Scope};
pub(super) use reports::{receive_report, report};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
    time::Duration,
};

// Outside both the desktop and web window spaces. Never published or persisted.
pub(super) const HOST: i64 = i64::MIN;

/// Whether a window has a page that shows its tabs. The host pool has none: paired devices view its tabs on their
/// own, so none of them is its active or visible tab.
pub(super) fn shows_tabs(win: i64) -> bool {
    win != HOST
}

const GRACE: Duration = Duration::from_secs(600);
type Key = (String, String);
struct View {
    tab: String,
    id: u64,
    link: Option<u64>,
    owner: bool,
    // Fixed at acquisition. Observing a folder and then promoting a first
    // CLI turn can otherwise make an ordinary tab look like a bot Home.
    native_home: Option<String>,
    host_tools: bool,
    // Only this peer's newly created session can accept the worker contract.
    fresh: bool,
    // The device is the authenticated peer in this view's Key, never a tool argument.
    worker: Option<reports::Worker>,
    // A reopened session may owe receipts without having a live worker contract.
    kept_reports: std::collections::BTreeMap<u64, reports::Kept>,
    scope: Scope,
    shown: bool,
    observing: bool,
    former: Vec<String>,
    omp: String,
    turn: u64,
    finished: bool,
    run: super::run::RunState,
}
#[derive(Default)]
struct Book {
    views: HashMap<Key, View>,
    ended: HashSet<Key>,
    gates: HashMap<Key, std::rc::Weak<tokio::sync::Mutex<()>>>,
    /// The hosts' tabs closed on this computer, read from `CLOSED_FILE` on first use.
    closed: Option<Vec<Closed>>,
}
thread_local! { static TABS: RefCell<Book> = RefCell::default(); }

pub(super) fn reset() {
    TABS.with_borrow_mut(|b| *b = Book::default());
}

impl View {
    fn new(tab: &str, id: u64, link: Option<u64>, owner: bool) -> Self {
        Self {
            tab: tab.to_owned(),
            id,
            link,
            owner,
            native_home: None,
            host_tools: false,
            fresh: false,
            worker: None,
            kept_reports: Default::default(),
            scope: Scope::detached(),
            // The owner's first tab.shown follows tab.open, with current group membership.
            shown: !owner,
            observing: false,
            former: vec![],
            omp: crate::web::uploads::uuid(),
            turn: 0,
            finished: true,
            run: Default::default(),
        }
    }
    fn emit(&self, rtab: &str, name: &str, arg: &Value) {
        if let Some(link) = self.link {
            remote::host_event([(link, self.id, rtab)], name, arg);
        }
    }
    fn host_turn(&self) -> Option<Value> {
        (self.owner && self.finished).then(|| json!({"omp":self.omp, "turn":self.turn}))
    }
    fn detach(&mut self) {
        self.scope.cancel();
        self.observing = false;
        if let Some(link) = self.link.take() {
            remote::drop_view(link, self.id);
        }
    }
}
impl Drop for View {
    fn drop(&mut self) {
        self.detach();
        away::ended(self);
        preview::forget(self.id);
        crate::terminal::local().release(|owner| owner == format!("peer:{}", self.id));
    }
}

pub(super) fn ended(tab: &str) {
    TABS.with_borrow_mut(|book| {
        book.views.retain(|key, v| {
            if v.tab != tab {
                return true;
            }
            if v.link.is_none() && !v.owner {
                book.ended.insert(key.clone());
            }
            v.emit(&key.1, "viewEnded", &Value::Null);
            false
        });
    });
}

pub(super) fn push(item: &Value) {
    if item["k"] == "gone"
        && let (Some(ctx), Some(tab)) = (super::ctx_of(DESKTOP), item["tab"].as_str())
    {
        note_closed(&ctx, tab);
    }
    if item["k"] == "emitView"
        && let Some(event) = item["event"].as_str()
    {
        let arg = match event {
            "scheduledRetry" => retry_arg(&item["arg"]),
            _ => item["arg"].clone(),
        };
        TABS.with_borrow(|book| {
            for ((_, rtab), v) in &book.views {
                if item["view"] == v.id && item["tab"] == v.tab {
                    v.emit(rtab, event, &arg);
                }
            }
        });
    }
}

/// A scheduled retry as the device reads it: the time left, never this computer's clock.
fn retry_arg(retry: &Value) -> Value {
    let Some(at) = retry["at"].as_f64() else {
        return Value::Null;
    };
    let left = (at - momo_base::clock::now_ms() as f64).max(0.0);
    let mut arg = json!({"remainingMs":left, "attempt":retry["attempt"]});
    if retry["limit"] == true {
        arg["limit"] = json!(true);
    }
    arg
}

/// The paired device whose tab runs `tab`'s turns, with that tab's id on the device. None for a window's tab,
/// whichever devices view it.
pub(super) fn owner(tab: &str) -> Option<Key> {
    TABS.with_borrow(|book| {
        let mut views = book.views.iter();
        let (key, _) = views.find(|(_, v)| v.owner && v.tab == tab)?;
        Some(key.clone())
    })
}

fn native_home_at_open(ctx: &Ctx, tab: &str) -> Option<String> {
    let control = crate::agentctl::service::instance(super::desktop_control::PORT).ok()?;
    ctx.with(|pool| {
        let entry = pool.entry(tab)?;
        let handle = entry.resume_handle.as_ref()?;
        let bots = control.bots();
        let bot = bots.of_folder(entry.cwd.as_deref()?)?;
        let saved = bot.home_handle.as_ref()?;
        (bot.home.as_ref() == Some(&handle.native_id)
            && saved.native_id == handle.native_id
            && saved.backend == handle.backend
            && !handle.is_worker())
        .then(|| bot.id.clone())
    })
}

/// Export only live owning views to the in-process Home check. A viewer
/// cannot lend its connection to another tab. Detach cancels old snapshots.
pub(super) fn home_peers(
    ctx: &Ctx,
) -> HashMap<String, crate::agentctl::service::home_repo::HomePeer> {
    TABS.with_borrow(|book| {
        ctx.with(|pool| {
            book.views
                .iter()
                .filter_map(|((peer, rtab), view)| {
                    let entry = pool.entry(&view.tab)?;
                    let link = view.link?;
                    if !view.owner
                        || entry.win_id != HOST
                        || entry.device.is_some()
                        || entry.hosted_view
                        || !entry.device_views.contains(&view.id)
                        || remote::devices::tab::is_item_tab(rtab)
                    {
                        return None;
                    }
                    let scope = view.scope.clone();
                    let device = peer.clone();
                    Some((
                        view.tab.clone(),
                        crate::agentctl::service::home_repo::HomePeer {
                            device: peer.clone(),
                            link,
                            lane: entry.page.lane.clone()?,
                            session: entry.session_file.clone()?,
                            stock_id: entry.session_id.clone(),
                            native_home: view.native_home.clone(),
                            live: std::sync::Arc::new(move || {
                                !scope.cancelled()
                                    && crate::hub::desktop::require_item_peer(&device, link).is_ok()
                            }),
                        },
                    ))
                })
                .collect()
        })
    })
}

pub(super) fn emit(tab: &str, name: &str, arg: &Value) {
    TABS.with_borrow(|book| {
        let views = book.views.iter().filter_map(|((_, rtab), v)| {
            if v.tab != tab {
                return None;
            }
            Some((v.link?, v.id, rtab.as_str()))
        });
        remote::host_event(views, name, arg);
    });
}

fn missing() -> Fault {
    Fault::new("unknown_tab", "This tab is not open on this connection")
}
fn blocked() -> Fault {
    Fault::new(
        "remote_blocked",
        "This operation is not available to this device",
    )
}
fn invalid() -> Fault {
    Fault::invalid_params("Invalid remote tab request")
}

/// A session here hands its folder to the device that runs its call. That very call has to name it
/// at every step, so a stopped call gives nothing more away.
async fn export(
    ctx: &Ctx,
    key: &Key,
    tab: &str,
    view: u64,
    cwd: Option<String>,
    params: &Value,
) -> R<Value> {
    attachments::export(ctx, view, tab, cwd, params, |path| {
        reports::named_folder(key, path)
    })
    .await
}

fn lookup(key: &Key, link: u64) -> R<(String, u64, bool)> {
    TABS.with_borrow(|book| {
        book.views
            .get(key)
            .filter(|v| v.link == Some(link))
            .map(|v| (v.tab.clone(), v.id, v.owner))
            .ok_or_else(missing)
    })
}

// A revoked device can already be offline, with only grace-period holders left.
pub(crate) fn revoked(peer: String) {
    crate::hub::post(move || {
        let keys = TABS.with_borrow_mut(|b| {
            b.ended.retain(|(device, _)| device != &peer);
            b.views
                .keys()
                .filter(|(device, _)| device == &peer)
                .cloned()
                .collect::<Vec<_>>()
        });
        for key in keys {
            super::spawn(async move {
                let gate = gate(&key);
                let _guard = gate.lock().await;
                if let Some(ctx) = super::ctx_of(DESKTOP) {
                    let _ = close(&ctx, &key).await;
                }
            });
        }
    });
}

pub(crate) fn disconnected(link: u64, revoked: bool) {
    crate::hub::post(move || {
        let held = TABS.with_borrow_mut(|b| {
            b.views
                .iter_mut()
                .filter_map(|(key, v)| {
                    if v.link != Some(link) {
                        return None;
                    }
                    v.detach();
                    Some((key.clone(), v.id))
                })
                .collect::<Vec<_>>()
        });
        for (key, id) in held {
            grace(key, id, revoked);
        }
    });
}

/// A tab without its device's link closes once its grace period ends with no work held in it.
fn grace(key: Key, id: u64, revoked: bool) {
    super::spawn(async move {
        loop {
            if !revoked {
                tokio::time::sleep(GRACE).await;
            }
            let Some(ctx) = super::ctx_of(DESKTOP) else {
                return;
            };
            let Some(tab) = TABS.with_borrow(|b| {
                b.views
                    .get(&key)
                    .filter(|v| v.id == id && v.link.is_none())
                    .map(|v| v.tab.clone())
            }) else {
                return;
            };
            if revoked || !held_open(&ctx, &tab, id) {
                let _ = close(&ctx, &key).await;
                return;
            }
        }
    });
}

/// Whether this computer is shared, and still with `device`.
fn shared_with(ctx: &Ctx, device: &str) -> R<bool> {
    let profile = ctx
        .with(|p| p.desktop.as_ref().map(|d| d.profile.clone()))
        .ok_or_else(no_desktop)?;
    let prefs = profile.join("prefs.json");
    let shared = crate::prefs::get(&prefs.to_string_lossy(), "remote.hostEnabled")?;
    Ok(shared == Some(json!(true))
        && remote::devices::naming::sole()?
            .paired_name(device)
            .is_some())
}

/// The tab a device's turn goes on in after this computer relaunched: the one that already shows its session, else
/// the device's own again, unstarted and without a link, as a lost link leaves it, so the device's next `tab.open`
/// takes it back. None while this computer is not shared, or not with that device any more, and for a managed
/// worker's tab (`item`): only its owner's receipt may run that worker again.
pub(super) async fn revive(
    ctx: &Ctx,
    mut key: Key,
    mut args: Acquire,
    saved: Option<&Value>,
) -> R<Option<String>> {
    let Some(file) = args.session_path.clone() else {
        return Ok(None);
    };
    if remote::devices::tab::is_item_tab(&key.1) {
        return Ok(None);
    }
    // The device may be back already and opening the same session.
    let gate = ctx.open_gate(None, &file);
    let _file_gate = gate.lock().await;
    // Sharing or the pairing can end while the file was held, and `revoked` finds no view to close yet.
    if !shared_with(ctx, &key.0)? {
        return Ok(None);
    }
    if let Some(tab) = ctx.view_target(&file).as_str() {
        return Ok(Some(tab.to_owned()));
    }
    let id = remote::next_id();
    let tab = format!("hosted-{id}");
    args.win = HOST;
    args.tab = tab.clone();
    args.defer_start = true;
    ctx.with(|p| {
        p.windows.entry(HOST).or_default();
    });
    if !ctx.acquire(args, saved).await?.0 {
        return Ok(None);
    }
    #[cfg(test)]
    let _ = tests::AFTER_REVIVE_ACQUIRE.try_with(|hook| hook(ctx));
    // Nothing yields from here until the view is in the book, where a later `revoked` finds it.
    if !shared_with(ctx, &key.0).unwrap_or(false) {
        ctx.release(&tab).await?;
        return Ok(None);
    }
    TABS.with_borrow_mut(|b| {
        // The device's tab moved on to another session meanwhile. Its next open still finds this one by its file.
        if b.views.contains_key(&key) {
            key.1.clone_from(&tab);
        }
        let mut view = View::new(&tab, id, None, true);
        view.native_home = native_home_at_open(ctx, &tab);
        b.views.insert(key.clone(), view);
    });
    ctx.device_view_added(&tab, id).await?;
    grace(key, id, false);
    Ok(Some(tab))
}

/// The paired devices whose tab here runs a turn (main's `HostServices.runningPeers` before the native cutover): the
/// host role's keep-awake and its "used by" list count them (`remote.devices.configure {runningPeers}`).
pub(super) fn running_peers(ctx: &Ctx) -> std::collections::BTreeSet<String> {
    TABS.with_borrow(|book| {
        book.views
            .iter()
            .filter(|(_, view)| {
                view.owner && ctx.with(|p| p.entry(&view.tab).is_some_and(|e| e.busy()))
            })
            .map(|((peer, _), _)| peer.clone())
            .collect()
    })
}

fn held_open(ctx: &Ctx, tab: &str, id: u64) -> bool {
    ctx.with(|p| {
        p.entry(tab).is_some_and(|e| {
            e.busy()
                || e.reject_close_busy()
                || away::pending(id)
                || e.awaiting_connection
                || e.scheduled_retry.is_some()
                || e.cut_off.is_some()
                || e.resuming
                || e.is_starting()
                || e.tracking.retry.is_some()
                || e.tracking.run.saga.is_some()
                || e.sign_ins > 0
                || !e.viewers.is_empty()
                || e.device_views.iter().any(|other| *other != id)
                || p.request_owners.iter().any(|(_, seq)| *seq == e.seq)
        })
    })
}

async fn close(ctx: &Ctx, key: &Key) -> R<()> {
    if let Some(v) = TABS.with_borrow_mut(|b| b.views.remove(key)) {
        if v.owner {
            ctx.release(&v.tab).await?;
        } else {
            ctx.device_view_left(&v.tab, v.id).await?;
        }
    }
    Ok(())
}

fn kept(ctx: &Ctx, device: &str) -> Value {
    let mut tabs = Vec::new();
    TABS.with_borrow(|book| {
        for ((peer, rtab), view) in &book.views {
            // A managed worker's tab goes back through its owner's receipt (`item`).
            if peer != device
                || remote::devices::tab::is_item_tab(rtab)
                || view.link.is_some()
                || !view.owner
                || !held_open(ctx, &view.tab, view.id)
            {
                continue;
            }
            ctx.with(|pool| {
                let Some(entry) = pool.entry(&view.tab) else {
                    return;
                };
                let Some(file) = &entry.session_file else {
                    return;
                };
                let state = if entry.awaiting_connection || entry.scheduled_retry.is_some() {
                    "waiting"
                } else if pool.request_owners.iter().any(|(_, seq)| *seq == entry.seq) {
                    "asking"
                // A turn a relaunch still owes reads idle until its omp is up.
                } else if entry.busy() || entry.resuming {
                    "running"
                } else {
                    "settling"
                };
                tabs.push(json!({
                    "rtab":rtab, "formerRtabs":view.former, "sessionPath":file,
                    "cwd":entry.cwd, "kind":entry.kind, "state":state
                }));
            });
        }
    });
    json!({"tabs":tabs})
}

/// How long a question for the kept tabs waits for this computer's launch: well under the device's own deadline.
const KEPT_WAIT: Duration = Duration::from_secs(15);

/// `kept` once this computer's relaunch has its interrupted turns back: before, a device that relaunched with it
/// would hear that nothing is kept, and never ask again on this link. `pending` when that takes longer.
async fn kept_after_launch(ctx: &Ctx, device: &str) -> Value {
    let launch = tokio::time::timeout(KEPT_WAIT, super::desktop_resume::revived()).await;
    let mut answer = kept(ctx, device);
    if launch.is_err() {
        answer["pending"] = json!(true);
    }
    answer
}

fn observe(ctx: &Ctx, tab: &str) {
    if let Some(lane) = ctx.with(|p| p.entry(tab)?.local_lane.clone()) {
        TABS.with_borrow_mut(|b| {
            for ((peer, _), v) in &mut b.views {
                if v.owner && v.tab == tab && v.link.is_some() && !v.observing {
                    v.observing = true;
                    crate::hub::desktop::bots::observe(peer, lane.clone(), v.scope.clone());
                }
            }
        });
    }
}

pub(super) fn spawned(tab: &str) {
    away::cancel(tab, None);
    let omp = crate::web::uploads::uuid();
    TABS.with_borrow_mut(|book| {
        for v in book.views.values_mut().filter(|v| v.tab == tab) {
            v.omp = omp.clone();
            v.turn = 0;
            v.finished = true;
            v.run = Default::default();
        }
    });
}

pub(super) fn status(ctx: &Ctx, tab: &str, payload: &Value) {
    if matches!(
        payload["status"].as_str(),
        Some("asleep" | "error" | "exited")
    ) {
        away::cancel(tab, None);
    }
    send_status(ctx, tab, payload, None);
}

/// Project only protocol state, a safe code and a reason older peers can read.
fn start_refusal(detail: &Value) -> Value {
    let mut safe = remote::devices::tab::start_refusal(detail);
    if detail["sessionHeld"] == true {
        safe["sessionHeld"] = json!(true);
    }
    let restart = &detail["restart"];
    if restart["attempt"].is_number() && restart["maxAttempts"].is_number() {
        safe["restart"] =
            json!({"attempt": restart["attempt"],"maxAttempts":restart["maxAttempts"]});
    }
    safe
}

#[test]
fn paired_start_errors_keep_a_safe_reason_for_older_clients() {
    let detail = json!({"status":"error","failure":{
        "code":"needs_account","message":"acc_fixture /private/token", "details":{"token":"private"}
    },"cwd":"/private/work", "accountId":"acc_fixture", "message":"secret", "token":"private"});
    let safe = start_refusal(&detail);
    assert_eq!(safe["code"], "needs_account");
    assert_eq!(safe["needsAccount"], true);
    assert!(safe["message"].as_str().unwrap().contains("Settings"));
    // A previous version keeps only these two fields.
    assert_eq!(safe.as_object().unwrap().len(), 3);
    assert!(!safe.to_string().contains("private") && !safe.to_string().contains("acc_"));
    let unknown = start_refusal(&json!({"code":"secret","message":"acc_fixture /private/token"}));
    assert_eq!(unknown["code"], "start_failed");
    assert!(!unknown.to_string().contains("secret") && !unknown.to_string().contains("private"));
}

fn send_status(ctx: &Ctx, tab: &str, payload: &Value, only: Option<u64>) {
    let Some(arg) = ctx.with(|p| {
        let e = p.entry(tab)?;
        if e.device_views.is_empty() {
            return None;
        }
        let mut state = payload["status"].as_str().unwrap_or(&e.status);
        let mut detail = payload.clone();
        if state == "waiting" {
            state = "error";
            detail["needsAccount"] = json!(true);
        }
        if state == "error" {
            detail = start_refusal(&detail);
        }
        // This host answers review through desktop_control, even for a tab without a bridge.
        detail["agentControlReview"] = Value::Bool(true);
        for name in ["sessionHeld", "slow", "queued", "needsAccount"] {
            if detail[name] != true
                && let Some(map) = detail.as_object_mut()
            {
                map.remove(name);
            }
        }
        // The legacy reader requires a string. An empty cwd keeps the peer's existing folder.
        let cwd = if state == "error" {
            ""
        } else {
            e.cwd.as_deref().unwrap_or_default()
        };
        let arg = json!({"status":state,"statusPayload":detail,"cwd":cwd,"kind":e.kind,
            "processAlive":matches!(state,"ready"|"starting"|"restarting")});
        Some(arg)
    }) else {
        return;
    };
    TABS.with_borrow(|book| {
        for ((_, rtab), view) in &book.views {
            if view.tab == tab && only.is_none_or(|id| id == view.id) {
                let mut payload = arg.clone();
                payload["omp"] = json!(view.omp);
                if let Some(turn) = view.host_turn() {
                    payload["hostTurn"] = turn;
                }
                view.emit(rtab, "status", &payload);
            }
        }
    });
    if arg["status"] == "ready" {
        observe(ctx, tab);
    }
}

async fn directory(cwd: &str) -> R<String> {
    if !std::path::Path::new(cwd).is_absolute() {
        return Err(invalid());
    }
    crate::hub::desktop::call_desktop("fs.directory", json!({"path":cwd}))
        .await?
        .as_str()
        .map(str::to_owned)
        .ok_or_else(invalid)
}

fn session_path<'a>(p: &'a Value, host: &str) -> R<Option<&'a str>> {
    let read = |key: &str| {
        p.get(key)
            .map(|v| {
                v.as_str()
                    .filter(|s| !s.is_empty() && !s.contains('\0'))
                    .ok_or_else(invalid)
            })
            .transpose()
    };
    let file = read("sessionPath")?;
    if let Some(reference) = read("sessionRef")? {
        if p["ownerDeviceId"] != host || file.is_some_and(|s| s != reference) {
            return Err(blocked());
        }
        return Ok(Some(reference));
    }
    Ok(file)
}

/// Re-read on bridge connect too: the peer's first visibility may predate the process.
pub(super) fn shown(tab: &str) -> bool {
    TABS.with_borrow(|b| {
        b.views
            .values()
            .any(|v| v.tab == tab && v.link.is_some() && v.shown)
    })
}

fn check_deleted(path: Option<&str>) -> R<()> {
    if let Some(reason) = path.and_then(|path| AcquireRefusal::for_file(path, None, None)) {
        return Err(reason.fault());
    }
    Ok(())
}

/// Return an existing local tab to view, or None after acquiring our own deferred lane.
async fn acquire_or_join(
    ctx: &Ctx,
    id: u64,
    path: Option<&str>,
    link: u64,
    params: &Value,
    caller: &crate::ipc::IpcContext,
) -> R<Option<String>> {
    let mut file = path.map(str::to_string);
    let mut kind = params["kind"].as_str().unwrap_or("agent").to_string();
    let mut cwd = params["cwd"].as_str().unwrap_or_default().to_string();

    if let Some(reference) = path
        && (reference.starts_with("momo-live:") || reference.starts_with("momo-journal:"))
    {
        let row = crate::sessions::ipc::opening_row(caller.clone(), reference).await?;
        if let Some(live) = row["ownerTabId"]
            .as_str()
            .filter(|_| row["liveRef"].is_string())
        {
            if !remote::has_link(link) {
                return Err(missing());
            }
            check_deleted(path)?;
            return Ok(Some(live.to_string()));
        }
        file = Some(row["path"].as_str().ok_or_else(missing)?.to_string());
    }
    use crate::ipc::tabs::opening;
    let mut backend = params
        .get("backend")
        .map(|b| serde_json::from_value(b.clone()).map_err(|_| invalid()))
        .transpose()?;
    let mut resume_handle = opening::resume(params, file.as_deref(), backend)?;
    // Only a handle recovered here may select a local account for a peer.
    let mut account_id = None;
    if resume_handle.is_none()
        && let Some(path) = file.as_deref()
        && let Some(handle) = opening::owner_resume(caller, path, backend).await?
    {
        file = Some(handle.native_id.clone());
        backend = Some(handle.backend);
        account_id = handle.account_id().map(str::to_owned);
        resume_handle = Some(handle);
    }
    if let Some(handle) = &resume_handle {
        if let Some(folder) = &handle.cwd {
            cwd = folder.to_string_lossy().into_owned();
        }
    } else if let Some(file) = file.as_deref() {
        let info = crate::sessions::ipc::stored_folder(caller, file).await?;
        if info["missing"] == true && info["kind"] != "chat" {
            return Err(Fault::new(
                "session_folder_missing",
                "The folder this session belongs in no longer exists",
            ));
        }
        if let Some(folder) = info["folder"].as_str().filter(|_| info["kind"] != "chat") {
            cwd = folder.to_owned();
        }
        if let Some(k) = info["kind"].as_str() {
            kind = k.to_owned();
        }
    }
    if cwd.is_empty() {
        let workspace = crate::hub::desktop::call_desktop(
            "fs.defaultWorkspace",
            json!({"home":momo_base::paths::momo_home(),"create":true}),
        )
        .await?;
        cwd = workspace.as_str().ok_or_else(invalid)?.to_string();
    }
    let cwd = directory(&cwd).await?;
    // A deletion or link close can win while stock reads the session header.
    if !remote::has_link(link) {
        return Err(missing());
    }
    check_deleted(path)?;
    ctx.with(|p| {
        p.windows.entry(HOST).or_default();
    });
    let fresh = params["fresh"] == true && file.is_none();
    let title = remote::devices::tab::saved_title(
        params.get("sessionTitle"),
        params.get("sessionTitleSource"),
    );
    let restored = title
        .as_ref()
        .map(|(text, source)| json!({"title":text,"titleSource":source}));
    let args = Acquire {
        win: HOST,
        tab: format!("hosted-{id}"),
        cwd,
        kind,
        title: title.map(|(text, _)| text),
        session_path: file,
        defer_start: true,
        backend,
        account_id,
        resume_handle,
        ..launch_options(params, fresh)
    };
    acquire_target(ctx, args, restored.as_ref(), path, link).await
}

fn launch_options(params: &Value, fresh: bool) -> Acquire {
    // Older peers send just the route. A parent on a peer has no local session
    // id, but the host needs to prepare scratch before the first adapter starts.
    let worker_route = params.get("workerRoute").filter(|_| fresh).cloned();
    Acquire {
        fresh,
        remote_parent: fresh && (params["workerScratch"] == true || worker_route.is_some()),
        worker_route,
        ..Default::default()
    }
}

// The file may differ from the catalog reference used for the gate.
// A window may have registered it during the header or directory lookup.
async fn acquire_target(
    ctx: &Ctx,
    args: Acquire,
    restored: Option<&Value>,
    path: Option<&str>,
    link: u64,
) -> R<Option<String>> {
    let resolved = args.session_path.clone();
    match ctx.try_acquire(args, restored).await? {
        Ok(()) => Ok(None),
        Err(AcquireRefusal::Held) => {
            if !remote::has_link(link) {
                return Err(missing());
            }
            check_deleted(path)?;
            resolved
                .as_deref()
                .and_then(|file| ctx.view_target(file).as_str().map(str::to_owned))
                .map(Some)
                .ok_or_else(|| AcquireRefusal::Held.fault())
        }
        Err(reason) => Err(reason.fault()),
    }
}

async fn open(
    ctx: &Ctx,
    host: &str,
    key: &Key,
    link: u64,
    params: &Value,
    caller: &crate::ipc::IpcContext,
) -> PeerReply {
    if params.get("ownerDeviceId").is_some_and(|v| v != host) {
        return Err(blocked().into());
    }
    if params
        .get("kind")
        .is_some_and(|v| v != "agent" && v != "chat")
        || params.get("fresh").is_some_and(|v| !v.is_boolean())
        || params.get("workerScratch").is_some_and(|v| !v.is_boolean())
        || params
            .get("cwd")
            .is_some_and(|v| v.as_str().is_none_or(|s| s.contains('\0')))
    {
        return Err(invalid().into());
    }
    if let Some(route) = params.get("workerRoute")
        && (route["slot"]
            .as_u64()
            .is_none_or(|slot| slot > 9_007_199_254_740_991)
            || route
                .get("nature")
                .is_some_and(|nature| nature != "complex" && nature != "light")
            || route.get("role").is_some_and(|role| {
                !crate::accounts::OrchestrationConfig::ROLES
                    .iter()
                    .any(|(key, _)| role.as_str() == Some(*key))
            }))
    {
        return Err(invalid().into());
    }
    let path = session_path(params, host)?;
    // From here on, also while the header is read, an automatic retirement leaves the session alone. It stays so when
    // this open is refused: the device tries again.
    let opening = path.map(|path| crate::sessions::deleted::Opening::begin(path, None));
    let gate = path.map(|file| ctx.open_gate(None, file));
    let _file_gate = if let Some(gate) = &gate {
        Some(gate.lock().await)
    } else {
        None
    };
    check_deleted(path)?;
    if !remote::has_link(link) {
        return Err(missing().into());
    }
    if TABS.with_borrow_mut(|b| b.ended.remove(key)) {
        // The device's view coming back by itself, of a tab a window here closed: nobody asked for it.
        if let Some(opening) = opening {
            opening.unasked();
        }
        return Err(LinkError::new(
            "view_ended",
            "The host window closed this session",
        ));
    }
    let id = remote::next_id();
    let mut target = path.and_then(|s| ctx.view_target(s).as_str().map(str::to_owned));
    if target.is_none() && !TABS.with_borrow(|b| b.views.contains_key(key)) {
        target = acquire_or_join(ctx, id, path, link, params, caller).await?;
    }
    if let Some(opening) = opening {
        opening.opened();
    }
    let host_tools = params["hostToolCalls"] == true;
    let existing = TABS.with_borrow_mut(|b| -> Result<_, LinkError> {
        if !b.views.contains_key(key)
            && let Some(tab) = &target
            && let Some(old) = b
                .views
                .iter()
                .find(|((peer, _), v)| peer == &key.0 && &v.tab == tab)
                .map(|(k, _)| k.clone())
        {
            if b.views[&old].link.is_some() {
                let mut refusal = LinkError::new(
                    "session_open_in_tab",
                    "Session is already open on this device",
                );
                refusal.holder = Some(json!({"device":old.0, "rtab":old.1, "name":""}));
                return Err(refusal);
            }
            if let Some(mut view) = b.views.remove(&old) {
                preview::forget(view.id);
                view.former.push(old.1);
                b.views.insert(key.clone(), view);
            }
        }
        let Some(v) = b.views.get_mut(key) else {
            return Ok(None);
        };
        if v.link.is_some_and(|old| old > link) {
            return Err(missing().into());
        }
        if v.link != Some(link) {
            v.detach();
            v.scope = Scope::detached();
            v.link = Some(link);
        }
        v.host_tools = host_tools;
        Ok(Some((v.tab.clone(), v.id, v.owner)))
    })?;
    let (tab, id, owner) = if let Some(existing) = existing {
        existing
    } else {
        let owner = target.is_none();
        let tab = target.unwrap_or_else(|| format!("hosted-{id}"));
        if !ctx.with(|p| {
            p.entry(&tab)
                .is_some_and(|e| e.device.is_none() && !e.hosted_view)
        }) {
            return Err(missing().into());
        }
        let mut view = View::new(&tab, id, Some(link), owner);
        view.host_tools = host_tools;
        if owner && path.is_some() {
            view.native_home = native_home_at_open(ctx, &tab);
        }
        view.fresh = owner && path.is_none() && params["fresh"] == true;
        TABS.with_borrow_mut(|b| b.views.insert(key.clone(), view));
        ctx.device_view_added(&tab, id).await?;
        (tab, id, owner)
    };
    if owner {
        super::session_prefs::peer_group(ctx, &tab, params["groupWorker"] == true);
    }
    let (cwd, kind, state, session, active) = ctx
        .with(|p| {
            let e = p.entry(&tab)?;
            let status = e
                .local_status
                .clone()
                .unwrap_or_else(|| json!({"status":e.status}));
            let mut session = json!({});
            if let Some(file) = &e.session_file {
                session["sessionFile"] = json!(file);
            }
            if let Some(s) = &e.session_id {
                session["sessionId"] = json!(s);
            }
            if let Some(title) = e.title.as_ref().and_then(|t| t.as_ref()) {
                session["sessionName"] = json!(title);
            }
            Some((
                e.cwd.clone()?,
                e.kind.clone(),
                status,
                session,
                e.sign_in_providers.clone(),
            ))
        })
        .ok_or_else(missing)?;
    let mut snapshot = ctx.device_snapshot(&tab);
    let attached = state["status"] != "asleep";
    let send =
        |name: &str, data: &Value| remote::host_event([(link, id, key.1.as_str())], name, data);
    if attached {
        if let Some(turn) = TABS.with_borrow(|book| book.views.get(key).and_then(View::host_turn)) {
            snapshot["run"]["hostTurn"] = turn;
            if let Some(outcome) = ctx.with(|p| p.entry(&tab)?.tracking.last_outcome().cloned()) {
                snapshot["run"]["lastRun"] = outcome;
            }
        }
        send("run", &snapshot["run"]);
        send_status(ctx, &tab, &state, Some(id));
        send("session", &session);
    }
    send("signIn", &json!({"active":active}));
    if attached {
        send("openAsks", &snapshot["asks"]);
    }
    send(
        "awaitingConnection",
        &json!(snapshot["awaitingConnection"] == true),
    );
    send("scheduledRetry", &retry_arg(&snapshot["scheduledRetry"]));
    send("cutOff", &snapshot["cutOff"]);
    reports::replay(key);
    Ok(json!({"cwd":cwd,"kind":kind,"attached":attached,"viewing":!owner}))
}

// Only the holder stamps a terminal attempt. Feed the same RunState as
// the desktop, since the pool projects the local batch on the next hub tick.
pub(super) fn batch(ctx: &Ctx, tab: &str, mut events: Vec<Value>) -> Vec<Value> {
    if !ctx.with(|p| p.entry(tab).is_some_and(|e| !e.device_views.is_empty())) {
        return events;
    }
    let mut stamped = Vec::new();
    let driver = TABS.with_borrow_mut(|book| {
        let mut driver = None;
        for ((peer, _), view) in &mut book.views {
            if view.tab != tab {
                continue;
            }
            if !view.owner {
                if view.link.is_some() {
                    driver.get_or_insert(peer.clone());
                }
                continue;
            }
            driver = Some(peer.clone());
            for (index, event) in events.iter_mut().enumerate() {
                if event["type"] == "agent_start" {
                    view.fresh = false;
                    view.finished = false;
                }
                if view.run.apply(event, momo_base::clock::now_ms() as i64)
                    && event["isTerminal"] != false
                {
                    view.turn += 1;
                    view.finished = true;
                    event["hostTurn"] = view.host_turn().unwrap();
                    stamped.push(index);
                }
            }
            break;
        }
        driver
    });
    let frame = Value::Array(events);
    emit(tab, "events", &frame);
    let tokens = remote::quota::reply_tokens(&frame);
    if tokens > 0
        && let Some(peer) = driver
        && let Some(profile) = ctx.with(|p| p.desktop.as_ref().map(|d| d.profile.clone()))
    {
        tokio::task::spawn_blocking(move || {
            let _ =
                remote::quota::record_tokens(&profile, remote::quota::Which::Peers, &peer, tokens);
        });
    }
    let Value::Array(mut events) = frame else {
        unreachable!()
    };
    for index in stamped {
        if let Some(event) = events[index].as_object_mut() {
            event.remove("hostTurn");
        }
    }
    events
}

/// A device's `login` started (`ended` None) or answered with its error, null when it connected. The device hears how
/// it ended: a sign-in whose end carries no outcome shows neither as connected nor as failed there.
fn sign_in(ctx: &Ctx, tab: &str, provider: &str, ended: Option<Option<String>>) {
    let error = ended.clone().flatten();
    ctx.note_sign_in(tab, ended.is_none(), Some((provider.to_owned(), error)));
    emit(tab, "signIn", &sign_in_arg(ctx, tab, provider, ended));
}

fn sign_in_arg(ctx: &Ctx, tab: &str, provider: &str, ended: Option<Option<String>>) -> Value {
    let providers = ctx
        .with(|p| p.entry(tab).map(|e| e.sign_in_providers.clone()))
        .unwrap_or_default();
    let mut arg = json!({"active":providers});
    if let Some(error) = ended {
        arg["ended"] = json!({"providerId":provider,"error":error});
    }
    arg
}

fn gate(key: &Key) -> Rc<tokio::sync::Mutex<()>> {
    TABS.with_borrow_mut(|b| {
        b.gates.retain(|_, v| v.strong_count() > 0);
        let slot = b.gates.entry(key.clone()).or_default();
        slot.upgrade().unwrap_or_else(|| {
            let gate = Rc::new(tokio::sync::Mutex::new(()));
            *slot = Rc::downgrade(&gate);
            gate
        })
    })
}

/// Use the same account switch as a window of the host, including a tab that has
/// no lane until its first account is selected. Never select against another pool.
pub(crate) async fn select_model(win: i64, tab: &str, command: &Value) -> R<()> {
    let field = |key: &str| command[key].as_str().filter(|s| !s.trim().is_empty());
    let (Some(account), Some(model)) = (field("accountId"), field("modelId")) else {
        return Err(invalid());
    };
    let request = json!({
        "tabId":tab, "accountId":account, "modelId":model,
        "subProvider":command["subProvider"],
    });
    super::selection::set_selection_in(Some(DESKTOP), win, request).await?
}

/// The host can accept the first account on an otherwise commandless tab.
/// Keep turns and unrelated commands behind the normal ready check.
pub(crate) async fn waiting_account_target(
    win: i64,
    tab: String,
) -> R<Option<super::CommandTarget>> {
    on_pool(Some(DESKTOP), move |ctx| {
        Box::pin(async move {
            ctx?.with(|pool| {
                let entry = pool
                    .entry(&tab)
                    .filter(|e| e.shown_in(win) && !e.hosted_view && e.device.is_some())?;
                let peer = entry.remote_tab()?;
                (peer.takes_commands()
                    && !peer.offline()
                    && peer.status_payload()["needsAccount"] == true)
                    .then_some(super::CommandTarget::Peer(peer))
            })
        })
    })
    .await
}

pub(crate) async fn workspace(peer: String, rtab: String, link: u64) -> R<Option<String>> {
    on_pool(Some(DESKTOP), move |ctx| {
        Box::pin(async move {
            let (tab, id, _) = lookup(&(peer, rtab), link)?;
            ctx.ok_or_else(no_desktop)?.with(|p| {
                p.entry(&tab)
                    .filter(|e| e.device.is_none() && e.device_views.contains(&id))
                    .map(|e| e.cwd.clone())
                    .ok_or_else(missing)
            })
        })
    })
    .await?
}

pub(crate) async fn request(
    events: Events,
    host: String,
    peer: String,
    method: String,
    params: Value,
    wire: WireRequest,
) -> PeerReply {
    on_pool(Some(DESKTOP), move |ctx| {
        Box::pin(async move {
            serve(
                ctx.ok_or_else(no_desktop)?,
                events,
                host,
                peer,
                method,
                params,
                wire,
            )
            .await
        })
    })
    .await?
}

async fn serve(
    ctx: Ctx,
    events: Events,
    host: String,
    peer: String,
    method: String,
    params: Value,
    wire: WireRequest,
) -> PeerReply {
    let profile = ctx
        .with(|p| p.desktop.as_ref().map(|d| d.profile.clone()))
        .ok_or_else(no_desktop)?;
    if !remote::has_link(wire.link) || !crate::hub::desktop::owns_peer(&events, &profile) {
        return Err(missing().into());
    }
    if method == "tabs.kept" {
        let answer = kept_after_launch(&ctx, &peer).await;
        // The wait can outlive the link, and with it the pairing.
        if !remote::has_link(wire.link) {
            return Err(missing().into());
        }
        return Ok(answer);
    }
    let rtab = params["rtab"]
        .as_str()
        .filter(|s| (1..=128).contains(&s.encode_utf16().count()))
        .ok_or_else(invalid)?;
    let caller = crate::ipc::IpcContext {
        user_data: Some(profile),
        caller: crate::ipc::Caller {
            key: format!("peer:{peer}"),
            device_id: Some(peer.clone()),
            window: None,
            conn_id: None,
            native_window: Some(false),
            schedule_reservation_id: None,
        },
    };
    if rtab == crate::ipc::fs::ROOMS_TAB {
        // The files of this computer's groups belong to no tab.
        return crate::ipc::fs::serve_rooms(&method, params, wire.link, &caller, events)
            .await
            .map_err(Into::into);
    }
    if let Some(bot) = crate::ipc::fs::served_bot(rtab).map(str::to_owned) {
        // Nor do the files a bot of this computer names in a group.
        return crate::ipc::fs::serve_bot(&bot, &method, params, wire.link, &caller, events)
            .await
            .map_err(Into::into);
    }
    let key = (peer, rtab.to_owned());
    if method == "host.item.command" {
        item::wait_setup(&ctx, &key, wire.link, &params["command"]).await?;
    }
    let gate = gate(&key);
    let guard = gate.lock().await;
    if !remote::has_link(wire.link) {
        return Err(missing().into());
    }
    let method = if rtab.starts_with("item-") || method.starts_with("host.item.") {
        let target = item::Target {
            ctx: &ctx,
            key: &key,
            wire: &wire,
            caller: &caller,
        };
        match target.route(&host, &method, &params).await? {
            item::Route::Forward(name) => name.to_owned(),
            item::Route::Answer(result) => return Ok(result),
            item::Route::Send(command) => {
                drop(guard);
                return command.send(&ctx).await.map_err(Into::into);
            }
        }
    } else if method == "tab.open"
        && session_path(&params, &host)?.is_some_and(|path| item::managed_session(&ctx, path))
    {
        return Err(blocked().into());
    } else {
        method
    };
    if method == "tab.open" {
        let result = open(&ctx, &host, &key, wire.link, &params, &caller).await;
        if !remote::has_link(wire.link) {
            disconnected(wire.link, false);
        }
        return result;
    }
    let closing = matches!(method.as_str(), "tab.close" | "tab.closeIfIdle");
    let conditional = method == "tab.closeIfIdle"
        || params["rejectIfBusy"] == true
        || params.get("expectedTurn").is_some();
    let found = lookup(&key, wire.link);
    if closing && found.is_err() && !TABS.with_borrow(|b| b.views.contains_key(&key)) {
        return Ok(if conditional {
            json!(true)
        } else {
            Value::Null
        });
    }
    let (tab, id, owner) = found?;
    if closing {
        if conditional && owner && held_open(&ctx, &tab, id) {
            return Ok(json!(false));
        }
        if let Some(turn) = params.get("expectedTurn")
            && TABS
                .with_borrow(|b| b.views.get(&key).and_then(View::host_turn))
                .as_ref()
                != Some(turn)
        {
            return Ok(json!(false));
        }
        close(&ctx, &key).await?;
        return Ok(if conditional {
            json!(true)
        } else {
            Value::Null
        });
    }
    let (win, lane, session, cwd) = ctx
        .with(|p| {
            let e = p
                .entry(&tab)
                .filter(|e| e.device.is_none() && !e.hosted_view && e.device_views.contains(&id))?;
            Some((
                e.win_id,
                e.local_lane.clone(),
                e.session_file.clone(),
                e.cwd.clone(),
            ))
        })
        .ok_or_else(missing)?;
    let lane = || lane.as_ref().ok_or_else(missing);
    match method.as_str() {
        attachments::EXPORT => {
            drop(guard);
            return export(&ctx, &key, &tab, id, cwd, &params)
                .await
                .map_err(Into::into);
        }
        attachments::RECEIVE => {
            drop(guard);
            return attachments::receive(&ctx, &key.0, &tab, session.as_deref(), &params)
                .await
                .map_err(Into::into);
        }
        name if name.starts_with("fs.")
            || name.starts_with("host.fs.")
            || name.starts_with("host.files.") =>
        {
            drop(guard);
            return crate::ipc::fs::serve_peer(name, cwd, params, wire.link, &caller, events)
                .await
                .map_err(Into::into);
        }
        name if name.starts_with("host.previewRelay.") || name.starts_with("host.portTunnel.") => {
            drop(guard);
            return preview::request(&ctx, &tab, id, wire.link, name, &params)
                .await
                .map_err(Into::into);
        }
        "tab.start" => {
            ctx.ensure_started(&tab).await?;
            if let Some(failure) = ctx.with(|p| p.entry(&tab)?.failure.clone()) {
                status(
                    &ctx,
                    &tab,
                    &json!({"status":"error","failure":failure,"needsAccount":failure["code"]=="needs_account"}),
                );
            }
        }
        "tab.shown" => {
            let shown = params["shown"].as_bool().ok_or_else(invalid)?;
            if owner && let Some(grouped) = params["groupWorker"].as_bool() {
                super::session_prefs::peer_group(&ctx, &tab, grouped);
            }
            TABS.with_borrow_mut(|b| {
                if let Some(view) = b.views.get_mut(&key) {
                    view.shown = shown;
                }
            });
            if win == HOST {
                super::session_prefs::shown_changed(&ctx, &tab);
            }
        }
        "tab.restart" | "tab.adoptCwd" if owner => {
            if params
                .get("sessionPath")
                .is_some_and(|v| v.as_str() != session.as_deref())
            {
                return Err(blocked().into());
            }
            let folder = match params.get("cwd") {
                Some(v) => Some(directory(v.as_str().ok_or_else(invalid)?).await?),
                None => None,
            };
            // The current lane may restart in place, even before a worker has a journal.
            // On a move, trust only the session held by this host, never the caller's path.
            if let Some(folder) = folder.as_deref()
                && !cwd
                    .as_deref()
                    .is_some_and(|from| crate::agentctl::runtime::same_bot_cwd(from, folder))
            {
                super::check_project_folder(folder, session.as_deref()).await?;
            }
            if method == "tab.restart" {
                let seq = ctx
                    .ask("restart", json!({"tab":tab}))
                    .await?
                    .as_u64()
                    .ok_or_else(missing)?;
                lane()?.restart_in(&tab, seq, folder, session);
            } else {
                let folder = folder.ok_or_else(invalid)?;
                lane()?.adopt_cwd(folder.clone());
                ctx.with(|p| {
                    if let Some(e) = p.entry_mut(&tab) {
                        e.cwd = Some(folder)
                    }
                });
            }
        }
        "tab.sideChannel" => {
            let frame = &params["frame"];
            if owner && frame["type"] == "host_tool_result" && frame["id"].is_string() {
                return away::answer(&key, frame).map_err(Into::into);
            }
            if owner && frame["type"] == "workerReportResult" {
                return reports::answer(&key, frame).await.map_err(Into::into);
            }
            if frame["type"] != "extension_ui_response" || !frame["id"].is_string() {
                return Err(blocked().into());
            }
            drop(guard);
            ctx.answer_from_device(&tab, frame, id).await?;
        }
        "tab.command" => {
            let cmd = &params["command"];
            if !cmd["type"].as_str().is_some_and(|s| !s.is_empty()) {
                return Err(invalid().into());
            }
            // Control tools use the authenticated rtab just like a page turn.
            // Never let the wire select an internal command, managed item or lane.
            if matches!(
                cmd["type"].as_str(),
                Some("agent_control_worker" | "agent_control_aside")
            ) {
                let worker = cmd["type"] == "agent_control_worker";
                if worker && !TABS.with_borrow(|book| book.views.get(&key).is_some_and(|v| v.fresh))
                {
                    return Err(blocked().into());
                }
                let allowed = if worker {
                    ["type", "from", "worktree"]
                } else {
                    ["type", "message", "images"]
                };
                if cmd
                    .as_object()
                    .is_none_or(|fields| fields.keys().any(|k| !allowed.contains(&k.as_str())))
                {
                    return Err(blocked().into());
                }
                let text = if worker { "from" } else { "message" };
                if cmd[text].as_str().is_none_or(|s| s.trim().is_empty())
                    || cmd.get("worktree").is_some_and(|v| v != false)
                    || cmd.get("images").is_some_and(|v| !v.is_array())
                {
                    return Err(invalid().into());
                }
                if crate::hub::desktop::uses_model(cmd) {
                    crate::hub::desktop::bots::reserve(
                        caller.user_data.as_deref().ok_or_else(no_desktop)?,
                        &key.0,
                        &format!("tab:{}", wire.key),
                        false,
                    )?;
                }
                let opener = if worker {
                    reports::opener(&key, &params)?
                } else {
                    None
                };
                drop(guard);
                let reply = super::desktop_control::command(
                    &ctx,
                    &tab,
                    cmd.clone(),
                    crate::sidecar::COMMAND_TIMEOUT,
                )
                .await?;
                if reply["success"] == true
                    && let Some(parent) = opener
                {
                    reports::bind(&key, id, parent)?;
                }
                return Ok(reply);
            }
            if cmd["type"] == "agent_control_attachment" {
                if !reports::requested_attachment(&key, cmd) {
                    return Err(blocked().into());
                }
                drop(guard);
                return super::desktop_control::command(
                    &ctx,
                    &tab,
                    cmd.clone(),
                    crate::sidecar::COMMAND_TIMEOUT,
                )
                .await
                .map_err(Into::into);
            }
            // The delivery receipt lives in the host's lane, never in the viewer.
            // Accept only the read for the tab resolved on this authenticated link.
            if cmd["type"] == "agent_control_sent" {
                let marks = cmd["marks"]
                    .as_array()
                    .filter(|marks| {
                        marks.len() <= crate::agentctl::journal::send_outbox::SEND_OUTBOX_MAX
                            && marks
                                .iter()
                                .all(|m| m.as_str().is_some_and(|s| !s.is_empty()))
                    })
                    .ok_or_else(invalid)?;
                drop(guard);
                return super::desktop_control::command(
                    &ctx,
                    &tab,
                    json!({"type":"agent_control_sent","marks":marks}),
                    std::time::Duration::from_secs(30),
                )
                .await
                .map_err(Into::into);
            }
            let mut request = json!({"tabId":tab,"command":cmd,"timeoutMs":params["timeoutMs"]});
            if cmd["type"] == "set_subagent_subscription"
                && let Some(level) = cmd["level"].as_str()
            {
                let view = super::state::LevelKey::View(id);
                request["command"]["level"] = json!(ctx.note_subagent_level(&tab, view, level));
            }
            if cmd["type"] == "login_cancel"
                && !ctx.with(|p| {
                    p.entry(&tab).is_some_and(|e| {
                        e.sign_ins > 0
                            && e.sign_in_link.as_ref().is_some_and(|link| {
                                link["url"].is_string() && link["url"] == cmd["url"]
                            })
                    })
                })
            {
                return Err(blocked().into());
            }
            let provider = if cmd["type"] == "login" {
                let provider = cmd["providerId"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(invalid)?;
                sign_in(&ctx, &tab, provider, None);
                Some(provider)
            } else {
                None
            };
            // login waits for an answer on the same tab. Never serialize reads,
            // prompts, Stop or an extension response behind another RPC.
            drop(guard);
            let mut result = crate::ipc::rpc::from_peer(caller, win, request, wire.key).await;
            if let Ok(reply) = &result
                && reply["success"] == true
                && lookup(&key, wire.link).is_ok_and(|(_, held, _)| held == id)
            {
                match cmd["type"].as_str() {
                    Some("browser_relay_start") => preview::remember(id, &reply["data"]),
                    Some("browser_relay_stop") => preview::forget(id),
                    _ => {}
                }
            }
            // Stock does not know the host's registered account. A ready replacement
            // can overtake a state read, so only decorate the lane that answered.
            if cmd["type"] == "get_state"
                && let Ok(response) = &mut result
                && response["success"] == true
                && let Some(state) = response["data"].as_object_mut()
            {
                ctx.with(|p| {
                    if let Some(e) = p.entry(&tab)
                        && let Some(current) = &e.local_lane
                        && lane().is_ok_and(|original| current.same_lane(original))
                    {
                        if let Some(account) = &e.account_id {
                            state.entry("accountId").or_insert_with(|| json!(account));
                        }
                        if let Some(backend) = e.backend {
                            state.entry("backend").or_insert_with(|| json!(backend));
                        }
                    }
                });
            }
            if let Some(provider) = provider {
                let error = super::sign_in_error(result.as_ref());
                sign_in(&ctx, &tab, provider, Some(error));
            }
            return result.map_err(Into::into);
        }
        "tab.cancelWait" | "tab.continueCut" | "tab.dismissCut" => {
            return super::desktop_resume::peer_step(&ctx, &method[4..], &tab)
                .await
                .map_err(Into::into);
        }
        "tab.syncImageGeneration" => {
            drop(guard);
            lane()?
                .bridge(
                    "image_generation_sync",
                    &json!({}),
                    crate::sidecar::COMMAND_TIMEOUT,
                )
                .await?;
        }
        "host.signIn.callback" => {
            drop(guard);
            return super::desktop_paired::sign_in_callback(&ctx, &tab, &params)
                .await
                .map_err(Into::into);
        }
        "terminal.request" => {
            let op = &params["operation"];
            if !crate::ipc::terminal::valid_page_operation(op)
                || op.get("ssh").is_some()
                || op.get("program").is_some()
            {
                return Err(invalid().into());
            }
            let terminals = crate::terminal::local();
            let owner = format!("peer:{id}");
            let binding = terminals.bind(&owner);
            let local = crate::terminal::Local {
                owner,
                cwd: cwd.ok_or_else(missing)?,
                session,
                env: crate::ipc::terminal::control_env(),
                viewer: win,
            };
            drop(guard);
            return terminals
                .request(
                    local,
                    op.clone(),
                    binding,
                    momo_base::clock::now_ms() as i64,
                )
                .await
                .map_err(Into::into);
        }
        _ => return Err(blocked().into()),
    }
    Ok(Value::Null)
}

/// A host's tab closed on this computer. The host knows it by its id here, or one it had before a relaunch; a tab
/// closed before it heard its session's lasting file is recognized by those alone.
#[derive(Clone, PartialEq, serde::Deserialize, serde::Serialize)]
struct Closed {
    device: String,
    rtabs: Vec<String>,
    session: Option<String>,
}

impl Closed {
    fn names(&self, device: &str, rtab: &str, session: &str) -> bool {
        self.device == device
            && (self.session.as_deref() == Some(session) || self.rtabs.iter().any(|id| id == rtab))
    }
}

const CLOSED_FILE: &str = "closed-host-tabs.json";
const CLOSED_MAX: usize = 200;

/// Reads or changes the hosts' tabs closed here, newest last. The host does not hear of every close (its link was
/// down until this computer quit, or the tab had never opened there) and would still name such a tab as kept.
fn closed<T>(ctx: &Ctx, work: impl FnOnce(&mut Vec<Closed>) -> T) -> Option<T> {
    use crate::disk::saves;
    let profile = ctx.with(|p| p.desktop.as_ref().map(|d| d.profile.clone()))?;
    let file = profile.join(CLOSED_FILE);
    let before = TABS
        .with_borrow_mut(|b| b.closed.take())
        .unwrap_or_else(|| {
            saves::waiting_content(&file)
                .or_else(|| std::fs::read(&file).ok())
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .unwrap_or_default()
        });
    let mut rows = before.clone();
    let result = work(&mut rows);
    if rows != before
        && let Err(error) = serde_json::to_vec(&rows)
            .map_err(Fault::internal)
            .and_then(|bytes| saves::write_kept(&file, &bytes, Some(0o600), 0o700))
    {
        eprintln!(
            "[peer] could not save the closed host tabs: {}",
            error.message
        );
    }
    TABS.with_borrow_mut(|b| b.closed = Some(rows));
    Some(result)
}

/// The end of a tab a host runs, unless this computer quits: a quit leaves the tab to come back.
fn note_closed(ctx: &Ctx, tab: &str) {
    let row = ctx.with(|p| {
        let entry = p.entry_any(tab).filter(|_| !p.quitting)?;
        let former = entry.former.iter().flat_map(|(_, ids)| ids);
        Some(Closed {
            device: entry.device.clone()?,
            rtabs: std::iter::once(&entry.tab_id)
                .chain(former)
                .cloned()
                .collect(),
            session: entry.session_file.clone(),
        })
    });
    if let Some(row) = row {
        closed(ctx, |rows| {
            rows.retain(|old| {
                old.device != row.device || old.session.is_none() || old.session != row.session
            });
            rows.push(row);
            rows.drain(..rows.len().saturating_sub(CLOSED_MAX));
        });
    }
}

/// A closed tab whose session a tab here shows again is the person's again, and may come back once more.
pub(super) fn forget_reopened(ctx: &Ctx) {
    closed(ctx, |rows| {
        rows.retain(|row| {
            let Some(file) = &row.session else {
                return true;
            };
            ctx.with(|p| p.owner_entry(Some(&row.device), file).is_none())
        });
    });
}

/// A tab a host keeps for this computer, from its answer to `tabs.kept` (`kept` on the host).
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Kept {
    rtab: String,
    former_rtabs: Vec<String>,
    session_path: String,
    cwd: String,
    kind: String,
    state: String,
    title: Option<String>,
}

fn kept_tabs(answer: &Value) -> Vec<Kept> {
    let rows = answer["tabs"].as_array().into_iter().flatten();
    rows.filter_map(|row| <Kept as serde::Deserialize>::deserialize(row).ok())
        .filter(|tab| {
            !tab.rtab.is_empty()
                && !remote::devices::tab::is_item_tab(&tab.rtab)
                && !tab.session_path.is_empty()
                && matches!(tab.kind.as_str(), "agent" | "chat")
                && matches!(
                    tab.state.as_str(),
                    "running" | "settling" | "asking" | "waiting"
                )
        })
        .collect()
}

/// The tabs `device` kept working for this computer come back attached once its link is up: a tab here that holds
/// the session but has not started (the saved layout restored it in the background) starts, and a session no tab
/// here holds (the saved layout lost it) opens behind the front window's tabs.
pub(crate) async fn readopt(device: String) {
    use remote::devices::{host_call, naming};
    let _ = on_pool(Some(DESKTOP), move |ctx| {
        Box::pin(async move {
            let (Some(ctx), Ok(devices)) = (ctx, naming::sole()) else {
                return;
            };
            let link = || {
                let hosts = devices.paired_hosts();
                hosts.into_iter().find(|(id, ..)| *id == device)?.2
            };
            let ask = async || {
                let method = host_call::KEPT_TABS_METHOD;
                host_call::request_in(&devices, &device, method, json!({}), None).await
            };
            let log = |step: &str, details: Value| {
                crate::tools::desktop_log("remote-tab", step, &details);
            };
            readopt_over(&ctx, &device, link, ask, log).await;
        })
    })
    .await;
}

/// `readopt` over the link `link` names now (None while it is down). Nothing is locked while the host is asked, and
/// an answer counts only on the link that was up when it was asked for: another one is asked again.
async fn readopt_over(
    ctx: &Ctx,
    device: &str,
    link: impl Fn() -> Option<u64>,
    ask: impl AsyncFn() -> R<Value>,
    log: impl Fn(&str, Value),
) {
    // A host can be back before the windows have their saved tabs, which then look lost.
    if !super::desktop_resume::restored().await {
        return;
    }
    let failed = |fault: Fault| {
        log(
            "readopt-failed",
            json!({"device":device, "error":fault.message}),
        )
    };
    while let Some(asked) = link() {
        let current = || link() == Some(asked);
        let mut pending = false;
        let answer = ask().await;
        if !current() {
            continue;
        }
        match answer {
            Ok(answer) => {
                // The host is still starting: it may have more tabs back by the next question.
                pending = answer["pending"] == true;
                for tab in kept_tabs(&answer) {
                    match adopt(ctx, device, &tab, &current).await {
                        Ok(Some(row)) => log("readopt", row),
                        Ok(None) => {}
                        Err(fault) => failed(fault),
                    }
                }
            }
            // Away again, or a host that does not know the question.
            Err(fault)
                if matches!(
                    fault.code.as_ref(),
                    "remote_offline" | "remote_unknown_device" | "unsupported"
                ) || fault.message.contains("[unsupported] ") => {}
            Err(fault) => failed(fault),
        }
        if current() {
            if !pending {
                return;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }
}

/// A CLI may have named the conversation while we were away. Match the
/// host's current rtab to this device's tab or a saved id of that same
/// provisional conversation. A folder can hold several independent chats.
fn provisional_holder(ctx: &Ctx, device: &str, kept: &Kept) -> Option<(String, bool)> {
    use crate::agent::journal::is_pending_native_id;
    let file = &kept.session_path;
    if !crate::schedules::rules::native_session_id(file)
        || file.contains(':')
        || is_pending_native_id(file)
    {
        return None;
    }
    ctx.with(|p| {
        let entry = p.entries.iter().find(|e| {
            e.device.as_deref() == Some(device)
                && e.session_file.as_deref().is_some_and(is_pending_native_id)
                && (e.tab_id == kept.rtab
                    || e.former.as_ref().is_some_and(|(path, ids)| {
                        e.session_file.as_ref() == Some(path) && ids.contains(&kept.rtab)
                    }))
        })?;
        Some((entry.tab_id.clone(), entry.status == "asleep"))
    })
}

/// The log's row of the tab that came back. None when its session stays as it is: a tab here already shows it, it
/// was closed or deleted here, or no window can take it.
async fn adopt(
    ctx: &Ctx,
    device: &str,
    kept: &Kept,
    current: impl Fn() -> bool,
) -> R<Option<Value>> {
    let file = &kept.session_path;
    let gate = ctx.open_gate(Some(device), file);
    let _guard = gate.lock().await;
    if !current() || ctx.with(|p| p.quitting) {
        return Ok(None);
    }
    let mut holder = ctx.with(|p| {
        let entry = p.owner_entry(Some(device), file)?;
        Some((entry.tab_id.clone(), entry.status == "asleep"))
    });
    let was_closed = |row: &Closed| row.names(device, &kept.rtab, file);
    if holder.is_some() {
        // Shown here again: a close before its file was known names it no more.
        closed(ctx, |rows| rows.retain(|row| !was_closed(row)));
    } else {
        if closed(ctx, |rows| rows.iter().any(was_closed)) != Some(false)
            || AcquireRefusal::for_file(file, Some(device), None).is_some()
        {
            return Ok(None);
        }
        holder = provisional_holder(ctx, device, kept);
        // Live tabs receive the host's session frame on their own link.
        // A sleeping tab needs the new id before start_tab opens that link.
        if let Some((tab, true)) = &holder {
            ctx.with(|p| {
                if let Some(entry) = p.entry_mut(tab)
                    && let Some(handle) = &mut entry.resume_handle
                    && Some(&handle.native_id) == entry.session_file.as_ref()
                {
                    file.clone_into(&mut handle.native_id);
                }
            });
            ctx.feed(
                tab,
                "session",
                &json!({"sessionFile":file,"sessionId":file}),
                true,
            )
            .await?;
        }
    }
    let held = holder.is_some();
    let tab = match holder {
        Some((_, false)) => return Ok(None),
        Some((tab, true)) => tab,
        None => {
            let Some(win) = ctx.with(|p| p.desktop.as_ref()?.published.first().copied()) else {
                return Ok(None);
            };
            let tab = ctx.with(super::state::Pool::mint_tab_id);
            let former = std::iter::once(&kept.rtab).chain(&kept.former_rtabs);
            let args = Acquire {
                win,
                tab: tab.clone(),
                device: Some(device.to_owned()),
                session_path: Some(file.clone()),
                cwd: kept.cwd.clone(),
                kind: kept.kind.clone(),
                title: kept.title.clone(),
                former_ids: Some(former.cloned().collect()),
                agent_opened: true,
                // Started below: an acquire that starts its tab shows it in a window with none in front.
                defer_start: true,
                ..Default::default()
            };
            if !ctx.acquire(args, None).await?.0 {
                return Ok(None);
            }
            tab
        }
    };
    ctx.start_tab(&tab).await?;
    let name = file.rsplit(['/', '\\']).next();
    let mut row = json!({"device":device, "rtab":kept.rtab, "formerRtabs":kept.former_rtabs, "session":name,
        "state":kept.state, "tab":tab});
    if held {
        row["held"] = json!(true);
    }
    Ok(Some(row))
}

#[cfg(test)]
pub(crate) use super::desktop_control::test_hosted_caller;
#[cfg(test)]
pub(crate) use reports::test_worker_reports;

#[cfg(test)]
pub(crate) async fn test_owner(
    events: Events,
    profile: std::path::PathBuf,
) -> tokio::sync::mpsc::UnboundedReceiver<Value> {
    test_owner_state(events, profile, Default::default()).await
}

#[cfg(test)]
pub(crate) async fn test_owner_state(
    events: Events,
    profile: std::path::PathBuf,
    state: std::sync::Arc<std::sync::Mutex<Option<Value>>>,
) -> tokio::sync::mpsc::UnboundedReceiver<Value> {
    on_pool(Some(DESKTOP), move |_| {
        Box::pin(async move {
            let owner = crate::hub::Local {
                ask: super::desktop_ask,
                push: super::desktop_push,
            };
            crate::hub::open_local(
                &super::KIND,
                DESKTOP,
                &super::turn::desktop_options(&profile),
                owner,
            )
            .unwrap();
            let ctx = super::ctx_of(DESKTOP).unwrap();
            let backend =
                crate::agent::BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex);
            *state.lock().unwrap() =
                Some(json!({"sessionFile":"/test/held.jsonl","backend":backend}));
            let seen = crate::sidecar::register_test_command_lane_shared("paired-holder", state);
            ctx.with(|p| {
                let mut entry = super::state::Entry::new(
                    p.next_seq(),
                    "paired-holder".into(),
                    7,
                    "agent".into(),
                    "ready".into(),
                );
                entry.local_status = Some(json!({"status":"ready"}));
                entry.cwd = Some(profile.to_string_lossy().into_owned());
                entry.backend = Some(backend);
                entry.local_lane = crate::sidecar::local_lane("paired-holder");
                p.windows.entry(7).or_default();
                p.desktop = Some(super::Desktop {
                    lane_runtime: tokio::runtime::Handle::current(),
                    slot: super::desktop_slot::Host::new(),
                    events,
                    inputs: json!({"prefs":profile.join("prefs.json")}),
                    profile,
                    bridge: Default::default(),
                    published: vec![7],
                    saving: false,
                    next: Default::default(),
                    paired: Default::default(),
                    removing: Default::default(),
                });
                p.entries.push(entry);
            });
            ctx.register_session_file("paired-holder", "/test/held.jsonl")
                .await
                .unwrap();
            seen
        })
    })
    .await
    .unwrap()
}
/// A view in the book as a device's link leaves it: `owner` runs its turns here, else it watches a window's tab.
#[cfg(test)]
pub(super) fn test_view(tab: &str, peer: &str, rtab: &str, owner: bool) {
    let view = View::new(tab, remote::next_id(), None, owner);
    TABS.with_borrow_mut(|b| b.views.insert((peer.into(), rtab.into()), view));
}

/// The owner's view of a tab here on `link`, under the same id across links as a reopened tab keeps it.
#[cfg(test)]
pub(super) fn test_linked_view(tab: &str, peer: &str, rtab: &str, link: u64) -> u64 {
    TABS.with_borrow_mut(|b| {
        let view = b
            .views
            .entry((peer.into(), rtab.into()))
            .or_insert_with(|| View::new(tab, remote::next_id(), None, true));
        view.link = Some(link);
        view.scope = Scope::detached();
        view.host_tools = true;
        away::replay(view, rtab);
        view.id
    })
}

/// A call of the session behind a view, handed to the viewing device.
#[cfg(test)]
pub(super) fn test_call(peer: &str, rtab: &str, payload: Value) -> impl Sized {
    TABS.with_borrow(|b| {
        let view = &b.views[&(peer.to_owned(), rtab.to_owned())];
        away::start(view, rtab, payload).unwrap()
    })
}

/// A window here closed the tab `rtab` of `peer` only watched, while the device was away.
#[cfg(test)]
pub(crate) async fn test_view_ended(peer: &str, rtab: &str) {
    let key = (peer.to_owned(), rtab.to_owned());
    on_pool(Some(DESKTOP), move |_| {
        Box::pin(async move {
            TABS.with_borrow_mut(|b| b.ended.insert(key));
        })
    })
    .await
    .unwrap();
}

#[cfg(test)]
pub(crate) async fn test_removing(path: std::path::PathBuf) {
    on_pool(Some(DESKTOP), move |ctx| {
        Box::pin(async move {
            // Held for the rest of the test's process.
            std::mem::forget(super::removing::Claim::take(&ctx.unwrap(), &path, false).unwrap());
        })
    })
    .await
    .unwrap();
}

#[cfg(test)]
pub(crate) async fn test_project_change(wire: &mut crate::remote::devices::routes::Loopback) {
    use crate::agentctl::service::{self, desktop::PORT};
    let bot = tempfile::tempdir().unwrap();
    let (events, _tx, _rx) = Events::capture();
    let control = super::selection::tests::bot_control(&events, PORT, bot.path(), "home");
    service::test_register(PORT, control.clone());
    let listing = wire
        .request("fs.listDirs", json!({"path":bot.path()}))
        .await;
    assert_eq!(listing["ok"], true, "{listing}");
    let picked = wire
        .request("fs.listDirs", json!({"path":bot.path(),"forProject":true}))
        .await;
    assert_eq!(picked["error"]["code"], "bot_home_only", "{picked}");
    super::check_project_folder(bot.path().to_str().unwrap(), Some("home"))
        .await
        .unwrap();
    for method in ["tab.restart", "tab.adoptCwd"] {
        let answer = wire
            .request(method, json!({"rtab":"r2","cwd":bot.path()}))
            .await;
        assert_eq!(
            answer["error"]["code"], "bot_home_only",
            "{method} {answer}"
        );
    }
    service::test_unregister(PORT);
    control.host.port().close();
}

#[cfg(test)]
pub(crate) async fn test_worker_bridge(peer: String, rtab: String) {
    on_pool(Some(DESKTOP), move |ctx| {
        Box::pin(async move {
            let tab = TABS.with_borrow(|b| b.views[&(peer, rtab)].tab.clone());
            ctx.unwrap().with(|p| {
                let entry = p.entry_mut(&tab).unwrap();
                entry.backend = Some(crate::agent::BackendId::Omp);
                entry.local_lane = crate::sidecar::local_lane("paired-worker-bridge");
            });
        })
    })
    .await
    .unwrap();
}

#[cfg(test)]
pub(crate) async fn test_owner_events(events: Vec<Value>) {
    on_pool(Some(DESKTOP), move |ctx| {
        Box::pin(async move {
            batch(&ctx.unwrap(), "paired-holder", events);
        })
    })
    .await
    .unwrap();
}

#[cfg(test)]
pub(crate) async fn test_finish(peer: String, rtab: String) {
    on_pool(Some(DESKTOP), move |ctx| {
        Box::pin(async move {
            let ctx = ctx.unwrap();
            let tab = TABS.with_borrow(|b| b.views[&(peer, rtab)].tab.clone());
            spawned(&tab);
            status(&ctx, &tab, &json!({"status":"ready"}));
            let events = vec![
                json!({"type":"agent_start"}),
                json!({"type":"agent_end","messages":[]}),
            ];
            let local = batch(&ctx, &tab, events);
            assert!(local[1].get("hostTurn").is_none());
        })
    })
    .await
    .unwrap();
}

#[cfg(test)]
pub(crate) async fn test_close() {
    on_pool(Some(DESKTOP), |ctx| {
        Box::pin(async move {
            let ctx = ctx.unwrap();
            assert!(ctx.with(|p| p.entry("paired-holder").unwrap().device_views.is_empty()));
            crate::sidecar::unregister_test_lane("paired-holder");
            super::close(DESKTOP);
        })
    })
    .await
    .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::devices::routes::Loopback;

    #[tokio::test]
    async fn home_tools_only_consider_a_connected_host_owner() {
        let (_dir, ctx) = super::super::desktop_resume::test_desktop_without_omp();
        ctx.name_lane("held", Some("local-lane".into()));
        let key = ("peer".to_string(), "rtab".to_string());
        let id = remote::next_id();
        ctx.with(|p| {
            let e = p.entry_mut("held").unwrap();
            e.win_id = HOST;
            e.session_file = Some("local-thread".into());
            e.device_views.push(id);
        });
        TABS.with_borrow_mut(|book| {
            book.views
                .insert(key.clone(), View::new("held", id, Some(id), false));
        });
        assert!(home_peers(&ctx).is_empty());
        TABS.with_borrow_mut(|book| book.views.get_mut(&key).unwrap().owner = true);
        let peer = home_peers(&ctx).remove("held").unwrap();
        assert_eq!(peer.lane, "local-lane");
        assert_eq!(peer.session, "local-thread");
        // A view alone cannot stand in for a live, authorized pairing.
        assert!(!(peer.live)());
        TABS.with_borrow_mut(|book| book.views.get_mut(&key).unwrap().detach());
        assert!(home_peers(&ctx).is_empty());
        TABS.with_borrow_mut(|book| book.views.remove(&key));
    }

    #[tokio::test]
    async fn paired_worker_scratch_precedes_the_worker_command_without_a_local_opener() {
        let instance = remote::next_id();
        crate::hub::open_local(
            &super::super::KIND,
            instance,
            &json!({}),
            crate::hub::Local {
                ask: |_, q, item| {
                    if q == "spawn" {
                        let worker = item["tab"] != "person" && item["fresh"] == true;
                        assert_eq!(item["parentUnknown"], worker, "{item}");
                        assert!(item["parentSession"].is_null());
                        assert_eq!(item["agentOpened"], false);
                    }
                    Box::pin(async { Ok(json!(false)) })
                },
                push: |_, _| {},
            },
        )
        .unwrap();
        let ctx = super::super::ctx_of(instance).unwrap();
        for (tab, params) in [
            ("person", json!({})),
            ("worker", json!({"workerRoute":{"role":"worker","slot":0}})),
            (
                "throwaway",
                json!({"workerRoute":{"role":"worker","slot":1,"nature":"light"}}),
            ),
            ("explicit", json!({"workerScratch":true})),
            (
                "restore",
                json!({"workerScratch":true,"workerRoute":{"slot":2}}),
            ),
        ] {
            let args = Acquire {
                win: HOST,
                tab: tab.into(),
                kind: "agent".into(),
                defer_start: true,
                ..launch_options(&params, tab != "restore")
            };
            assert!(ctx.acquire(args, None).await.unwrap().0);
        }
        super::super::close(instance);
    }

    /// The device's sign-in panel reads the end of a login from `ended` alone (`listen.rs::feed_sign_in`).
    #[tokio::test]
    async fn a_device_hears_how_the_sign_in_it_asked_for_ended() {
        let (_home, ctx) = crate::pool::desktop_resume::test_desktop();
        for (result, error) in [
            (Ok(json!({"success":true})), Value::Null),
            (
                Ok(json!({"success":false,"error":"Login cancelled"})),
                json!("Login cancelled"),
            ),
            (Err(Fault::new("timeout", "No answer")), json!("No answer")),
        ] {
            sign_in(&ctx, "held", "anthropic", None);
            assert_eq!(
                sign_in_arg(&ctx, "held", "anthropic", None),
                json!({"active":["anthropic"]})
            );
            let ended = Some(super::super::sign_in_error(result.as_ref()));
            sign_in(&ctx, "held", "anthropic", ended.clone());
            assert!(!ctx.sign_in_active("held"));
            assert_eq!(
                sign_in_arg(&ctx, "held", "anthropic", ended),
                json!({"active":[],"ended":{"providerId":"anthropic","error":error}})
            );
        }
    }

    #[tokio::test]
    async fn late_window_owner_is_joined_and_other_acquire_failures_never_point_to_a_tab() {
        // Loopback registers a process-wide device. Other tests need naming::sole().
        let _lock = crate::ipc::TEST_LOCK.lock().await;
        let home = tempfile::tempdir().unwrap();
        let (events, _keep, _frames) = Events::capture();
        let wire = Loopback::open(home.path(), events, |_, _, _, _, _, _| unreachable!()).await;
        let instance = remote::next_id();
        crate::hub::open_local(
            &super::super::KIND,
            instance,
            &json!({}),
            crate::hub::Local {
                ask: |id, q, item| {
                    let result = match (q, item["tab"].as_str()) {
                        ("blocked", Some("raced")) => {
                            // The previous owner lookup saw nothing. A window registers the
                            // resolved file before the earlier negative admission reply arrives.
                            super::super::ctx_of(id)
                                .unwrap()
                                .seed(&[json!({"tab":"local","win":1,"sessionFile":"thread"})]);
                            Ok(json!(false))
                        }
                        ("spawn", Some("launch")) | ("acquired", Some("register")) => {
                            Err(Fault::internal("private host failure"))
                        }
                        ("spawn", Some("raced")) => panic!("a second lane was started"),
                        _ => Ok(Value::Null),
                    };
                    Box::pin(async move { result })
                },
                push: |_, _| {},
            },
        )
        .unwrap();
        let ctx = super::super::ctx_of(instance).unwrap();
        let attempt = |tab: &str, file: &str| {
            acquire_target(
                &ctx,
                Acquire {
                    tab: tab.into(),
                    win: HOST,
                    session_path: Some(file.into()),
                    defer_start: true,
                    ..Default::default()
                },
                None,
                Some("catalog-ref"),
                wire.link,
            )
        };
        assert_eq!(
            attempt("raced", "thread").await.unwrap().as_deref(),
            Some("local")
        );
        for (tab, code) in [
            ("launch", "session_start_failed"),
            ("register", "session_registration_failed"),
        ] {
            let error = attempt(tab, "other").await.unwrap_err();
            assert_eq!(error.code, code);
            assert!(!error.message.contains("private"));
            assert!(ctx.with(|p| !p.has(tab) && p.find_owner(None, "other").is_none()));
        }
        super::super::close(instance);
    }

    #[tokio::test]
    async fn fanout_targets_only_the_live_views_of_the_emitting_tab() {
        let _lock = crate::ipc::TEST_LOCK.lock().await;
        let home = tempfile::tempdir().unwrap();
        let (events, _keep, _frames) = Events::capture();
        let mut wire = Loopback::open(home.path(), events, |_, _, _, _, _, _| unreachable!()).await;
        TABS.with_borrow_mut(|book| {
            for (id, rtab, tab, link) in [
                (1, "other", "b", Some(wire.link)),
                (2, "left", "a", Some(wire.link)),
                (3, "away", "a", None),
                (4, "right", "a", Some(wire.link)),
            ] {
                let view = View::new(tab, id, link, false);
                book.views.insert((wire.peer.clone(), rtab.into()), view);
            }
        });
        let update = json!([
            {"type":"message_update", "message":{"timestamp":1,"content":[]}},
            {"type":"model_changed"},
            {"type":"thinking_level_changed","configured":"high","thinkingLevel":"high"}
        ]);
        emit("a", "events", &update);
        ended("b");
        let mut seen = Vec::new();
        for _ in 0..2 {
            let event = wire.event("tab.event").await;
            assert_eq!(event["name"], "events");
            assert_eq!(event["arg"], update);
            seen.push(event["rtab"].as_str().unwrap().to_owned());
        }
        seen.sort();
        assert_eq!(seen, ["left", "right"]);
        assert_eq!(wire.event("tab.event").await["name"], "viewEnded");
        reset();
    }

    #[tokio::test]
    async fn a_hosts_scheduled_retry_reaches_the_device_as_time_left() {
        let _lock = crate::ipc::TEST_LOCK.lock().await;
        let home = tempfile::tempdir().unwrap();
        let (events, _keep, _frames) = Events::capture();
        let mut wire = Loopback::open(home.path(), events, |_, _, _, _, _, _| unreachable!()).await;
        test_view("a", &wire.peer, "r1", true);
        let view = TABS.with_borrow_mut(|b| {
            let view = b.views.values_mut().next().unwrap();
            view.link = Some(wire.link);
            view.id
        });
        let now = momo_base::clock::now_ms() as f64;
        for retry in [
            json!({"at":now + 60_000.0,"attempt":1,"limit":true}),
            json!({"at":now - 1.0,"attempt":3}),
            Value::Null,
        ] {
            push(
                &json!({"k":"emitView","tab":"a","view":view,"event":"scheduledRetry","arg":retry}),
            );
        }
        let limit = wire.tab_event("r1", "scheduledRetry").await;
        let left = limit["remainingMs"].as_f64().expect("time left");
        assert!((1.0..=60_000.0).contains(&left), "{limit}");
        assert_eq!(limit, json!({"remainingMs":left,"attempt":1,"limit":true}));
        let due = wire.tab_event("r1", "scheduledRetry").await;
        assert_eq!(due, json!({"remainingMs":0.0,"attempt":3}));
        assert_eq!(wire.tab_event("r1", "scheduledRetry").await, Value::Null);
        reset();
    }

    /// A device's turn the last process of this computer left running, in `home`.
    fn cut(home: &std::path::Path, peer: &str) -> (String, Value) {
        let file = home.join("turn.jsonl").to_string_lossy().into_owned();
        std::fs::write(&file, "").unwrap();
        let marker = json!({"window":HOST,"tab":"hosted-1","cwd":home,"kind":"agent","sessionPath":file,
            "startedAt":1.0,"reason":"running","peer":peer,"rtab":"before"});
        (file, marker)
    }

    /// The person's "share this computer" switch, as Settings stores it.
    fn share(home: &std::path::Path) {
        let prefs = home.join("prefs.json");
        crate::prefs::set(&prefs.to_string_lossy(), "remote.hostEnabled", json!(true)).unwrap();
    }

    fn hosted(ctx: &Ctx) -> Vec<String> {
        ctx.with(|p| {
            let entries = p.entries.iter().filter(|e| e.win_id == HOST);
            entries.map(|e| e.tab_id.clone()).collect()
        })
    }

    #[tokio::test]
    async fn a_relaunched_host_continues_a_device_turn_in_a_tab_the_device_takes_back() {
        use crate::pool::desktop_resume::{test_desktop_without_omp, test_relaunch};
        let _lock = crate::ipc::TEST_LOCK.lock().await;
        let (home, ctx) = test_desktop_without_omp();
        let (events, _keep, _frames) = Events::capture();
        let mut wire = Loopback::open(home.path(), events, |_, _, _, _, _, _| unreachable!()).await;
        share(home.path());
        let (file, marker) = cut(home.path(), &wire.peer);
        let saved = test_relaunch(&json!([marker])).await;
        let tabs = hosted(&ctx);
        assert_eq!(
            tabs.len(),
            1,
            "the turn goes on outside this computer's windows"
        );
        assert_eq!(saved.as_array().unwrap().len(), 1);
        assert_eq!(saved[0]["tab"], tabs[0]);
        assert_eq!(saved[0]["peer"], wire.peer);
        assert_eq!(saved[0]["rtab"], "before");
        // The turn is owed but not started: the device is told it runs, under the id it knew.
        let kept = kept(&ctx, &wire.peer);
        assert_eq!(kept["tabs"][0]["state"], "running", "{kept}");
        assert_eq!(kept["tabs"][0]["rtab"], "before");
        assert_eq!(kept["tabs"][0]["sessionPath"], file);
        let other = super::kept(&ctx, "another-device");
        assert_eq!(other, json!({"tabs":[]}), "only the device's own tabs");

        let caller = crate::ipc::IpcContext {
            user_data: Some(home.path().to_owned()),
            caller: crate::ipc::Caller {
                key: format!("peer:{}", wire.peer),
                device_id: Some(wire.peer.clone()),
                window: None,
                conn_id: None,
                native_window: Some(false),
                schedule_reservation_id: None,
            },
        };
        let retry =
            json!({"at":momo_base::clock::now_ms() as f64 + 60_000.0,"attempt":1,"limit":true});
        ctx.with(|p| p.entry_mut(&tabs[0]).unwrap().scheduled_retry = Some(retry));
        let key = (wire.peer.clone(), "after".to_string());
        let params = json!({"rtab":"after","sessionPath":file});
        let opened = open(&ctx, &wire.host, &key, wire.link, &params, &caller)
            .await
            .unwrap();
        assert_eq!(opened["viewing"], false);
        assert_eq!(hosted(&ctx), tabs, "no second tab on the session");
        let (tab, former) =
            TABS.with_borrow(|b| (b.views[&key].tab.clone(), b.views[&key].former.clone()));
        assert_eq!(tab, tabs[0]);
        assert_eq!(former, ["before"]);
        let left = wire.tab_event("after", "scheduledRetry").await;
        assert!(
            left["remainingMs"].as_f64().is_some_and(|ms| ms > 0.0),
            "{left}"
        );
        reset();
    }

    #[tokio::test]
    async fn a_turn_given_back_to_a_device_that_stays_away_closes_once_it_is_over() {
        use crate::pool::desktop_resume::{test_desktop_without_omp, test_relaunch};
        let _lock = crate::ipc::TEST_LOCK.lock().await;
        let (home, ctx) = test_desktop_without_omp();
        let (events, _keep, _frames) = Events::capture();
        let wire = Loopback::open(home.path(), events, |_, _, _, _, _, _| unreachable!()).await;
        share(home.path());
        let (_, marker) = cut(home.path(), &wire.peer);
        test_relaunch(&json!([marker])).await;
        let tabs = hosted(&ctx);
        assert_eq!(tabs.len(), 1);
        tokio::time::pause();
        let grace_passes = async || {
            crate::hub::run_here();
            tokio::time::advance(GRACE + Duration::from_secs(1)).await;
            crate::hub::run_here();
        };
        grace_passes().await;
        assert_eq!(hosted(&ctx), tabs, "the turn is still owed");
        ctx.with(|p| p.entry_mut(&tabs[0]).unwrap().resuming = false);
        grace_passes().await;
        assert!(hosted(&ctx).is_empty());
        assert_eq!(owner(&tabs[0]), None);
    }

    #[tokio::test]
    async fn a_device_turn_whose_session_a_window_shows_goes_on_there_once() {
        use crate::pool::desktop_resume::{test_desktop_without_omp, test_relaunch};
        let _lock = crate::ipc::TEST_LOCK.lock().await;
        let (home, ctx) = test_desktop_without_omp();
        let (events, _keep, _frames) = Events::capture();
        let wire = Loopback::open(home.path(), events, |_, _, _, _, _, _| unreachable!()).await;
        share(home.path());
        let (file, marker) = cut(home.path(), &wire.peer);
        ctx.register_session_file("held", &file).await.unwrap();
        let saved = test_relaunch(&json!([marker])).await;
        assert!(hosted(&ctx).is_empty());
        assert_eq!(saved.as_array().unwrap().len(), 1);
        assert_eq!(saved[0]["tab"], "held");
        assert!(saved[0]["peer"].is_null(), "the turn is the window's now");
    }

    /// A relaunch whose turn's file is held while the device's access ends.
    async fn access_ends_while_the_file_is_held(end: impl FnOnce(&Loopback, &std::path::Path)) {
        use crate::pool::desktop_resume::{test_desktop_without_omp, test_relaunch};
        let _lock = crate::ipc::TEST_LOCK.lock().await;
        let (home, ctx) = test_desktop_without_omp();
        let (events, _keep, _frames) = Events::capture();
        let wire = Loopback::open(home.path(), events, |_, _, _, _, _, _| unreachable!()).await;
        share(home.path());
        let (file, marker) = cut(home.path(), &wire.peer);
        let gate = ctx.open_gate(None, &file);
        let open = gate.lock().await;
        let ending = async {
            for _ in 0..5 {
                tokio::task::yield_now().await;
            }
            end(&wire, home.path());
            crate::hub::run_here();
            drop(open);
        };
        let markers = json!([marker]);
        tokio::join!(test_relaunch(&markers), ending);
        assert!(hosted(&ctx).is_empty());
        assert!(TABS.with_borrow(|b| b.views.is_empty()));
        reset();
    }

    #[tokio::test]
    async fn a_pairing_that_ends_while_the_file_is_held_gives_no_turn_back() {
        access_ends_while_the_file_is_held(|wire, _| {
            wire.revoke();
            revoked(wire.peer.clone());
        })
        .await;
    }

    #[tokio::test]
    async fn sharing_that_ends_while_the_file_is_held_gives_no_turn_back() {
        access_ends_while_the_file_is_held(|_, home| {
            let prefs = home.join("prefs.json");
            let prefs = prefs.to_string_lossy();
            crate::prefs::set(&prefs, "remote.hostEnabled", json!(false)).unwrap();
        })
        .await;
    }

    tokio::task_local! {
        pub(super) static AFTER_REVIVE_ACQUIRE: Box<dyn Fn(&Ctx)>;
    }

    #[tokio::test]
    async fn a_pairing_that_ends_while_the_tab_is_made_gives_no_turn_back() {
        let _lock = crate::ipc::TEST_LOCK.lock().await;
        let (home, ctx) = crate::pool::desktop_resume::test_desktop_without_omp();
        let (events, _keep, _frames) = Events::capture();
        let wire = Loopback::open(home.path(), events, |_, _, _, _, _, _| unreachable!()).await;
        share(home.path());
        let (file, _) = cut(home.path(), &wire.peer);
        let args = Acquire {
            cwd: home.path().to_string_lossy().into_owned(),
            session_path: Some(file),
            kind: "agent".into(),
            ..Default::default()
        };
        let key = (wire.peer.clone(), "before".to_owned());
        // Revoke synchronously after acquisition, before revive can recheck the pairing.
        let ending = Box::new(move |ctx: &Ctx| {
            assert_eq!(hosted(ctx).len(), 1);
            assert!(TABS.with_borrow(|b| b.views.is_empty()));
            wire.revoke();
            revoked(wire.peer.clone());
            crate::hub::run_here();
        });
        let tab = AFTER_REVIVE_ACQUIRE
            .scope(ending, revive(&ctx, key, args, None))
            .await;
        assert_eq!(tab.unwrap(), None);
        assert!(hosted(&ctx).is_empty());
        assert!(TABS.with_borrow(|b| b.views.is_empty()));
        reset();
    }

    #[tokio::test]
    async fn a_managed_workers_turn_is_left_to_its_owners_receipt() {
        use crate::pool::desktop_resume::{test_desktop_without_omp, test_relaunch};
        let _lock = crate::ipc::TEST_LOCK.lock().await;
        let (home, ctx) = test_desktop_without_omp();
        let (events, _keep, _frames) = Events::capture();
        let wire = Loopback::open(home.path(), events, |_, _, _, _, _, _| unreachable!()).await;
        share(home.path());
        let (file, mut marker) = cut(home.path(), &wire.peer);
        let item = "item-0123456789abcdef0123456789abcdef";
        marker["rtab"] = json!(item);
        assert_eq!(test_relaunch(&json!([marker])).await, json!([]));
        assert!(hosted(&ctx).is_empty());
        // Nor is a live one offered as an ordinary tab.
        ctx.register_session_file("held", &file).await.unwrap();
        ctx.with(|p| p.entry_mut("held").unwrap().tracking.run.running = true);
        test_view("held", &wire.peer, item, true);
        assert_eq!(kept(&ctx, &wire.peer), json!({"tabs":[]}));
        test_view("held", &wire.peer, "plain", true);
        assert_eq!(kept(&ctx, &wire.peer)["tabs"][0]["rtab"], "plain");
        reset();
    }

    #[tokio::test]
    async fn a_device_that_asks_before_this_computers_launch_hears_of_the_turns_it_gives_back() {
        use crate::pool::desktop_resume::{test_desktop_without_omp, test_relaunch};
        let _lock = crate::ipc::TEST_LOCK.lock().await;
        let (home, ctx) = test_desktop_without_omp();
        let (events, _keep, _frames) = Events::capture();
        let wire = Loopback::open(home.path(), events, |_, _, _, _, _, _| unreachable!()).await;
        share(home.path());
        let (file, marker) = cut(home.path(), &wire.peer);
        let markers = json!([marker]);
        let launch = async {
            for _ in 0..5 {
                tokio::task::yield_now().await;
            }
            test_relaunch(&markers).await
        };
        let (answer, _) = tokio::join!(kept_after_launch(&ctx, &wire.peer), launch);
        assert_eq!(answer["tabs"][0]["sessionPath"], file, "{answer}");
        assert!(answer.get("pending").is_none());
        reset();
    }

    #[tokio::test(start_paused = true)]
    async fn a_launch_that_takes_long_answers_that_more_may_come() {
        let (_home, ctx) = crate::pool::desktop_resume::test_desktop_without_omp();
        let answer = kept_after_launch(&ctx, "laptop").await;
        assert_eq!(answer, json!({"tabs":[], "pending":true}));
    }

    #[tokio::test]
    async fn a_device_turn_stays_cut_while_this_computer_is_not_shared() {
        use crate::pool::desktop_resume::{test_desktop_without_omp, test_relaunch};
        let _lock = crate::ipc::TEST_LOCK.lock().await;
        let (home, ctx) = test_desktop_without_omp();
        let (events, _keep, _frames) = Events::capture();
        let wire = Loopback::open(home.path(), events, |_, _, _, _, _, _| unreachable!()).await;
        let (_, marker) = cut(home.path(), &wire.peer);
        assert_eq!(test_relaunch(&json!([marker])).await, json!([]));
        assert!(hosted(&ctx).is_empty());
    }

    #[tokio::test]
    async fn a_removed_device_is_given_no_turn_back() {
        use crate::pool::desktop_resume::{test_desktop_without_omp, test_relaunch};
        let _lock = crate::ipc::TEST_LOCK.lock().await;
        let (home, ctx) = test_desktop_without_omp();
        let (events, _keep, _frames) = Events::capture();
        let wire = Loopback::open(home.path(), events, |_, _, _, _, _, _| unreachable!()).await;
        share(home.path());
        wire.revoke();
        let (_, marker) = cut(home.path(), &wire.peer);
        assert_eq!(test_relaunch(&json!([marker])).await, json!([]));
        assert!(hosted(&ctx).is_empty());
    }

    /// The device's side of a host's kept tabs: a desktop whose window 6 shows `held`, the host `studio` answering
    /// `answers` in turn on the link `link`, and what the log was told.
    struct Device {
        ctx: Ctx,
        link: std::cell::Cell<Option<u64>>,
        answers: RefCell<std::collections::VecDeque<R<Value>>>,
        asked: std::cell::Cell<usize>,
        log: RefCell<Vec<(String, Value)>>,
        // The link each question leaves behind, when it changes while the host answers.
        next_link: std::cell::Cell<Option<Option<u64>>>,
    }

    impl Device {
        fn open() -> (tempfile::TempDir, Self) {
            let (home, ctx) = crate::pool::desktop_resume::test_desktop_without_omp();
            let window = json!({"win":6,"register":true,"cwd":"/work"});
            ctx.set_window_cwd(&super::super::state::P(window)).unwrap();
            ctx.with(|p| {
                p.active_by_window.insert(6, "held".into());
                p.visible_by_window.insert(6, vec!["held".into()]);
            });
            let device = Self {
                ctx,
                link: Some(1).into(),
                answers: Default::default(),
                asked: Default::default(),
                log: Default::default(),
                next_link: Default::default(),
            };
            (home, device)
        }

        /// The host's link comes up and it answers with `tabs`.
        async fn online(&self, tabs: Value) {
            self.answers
                .borrow_mut()
                .push_back(Ok(json!({"tabs":tabs})));
            self.ask().await;
        }

        async fn ask(&self) {
            let ask = async || {
                self.asked.set(self.asked.get() + 1);
                // The host's answer takes its time.
                tokio::task::yield_now().await;
                if let Some(link) = self.next_link.take() {
                    self.link.set(link);
                }
                let mut answers = self.answers.borrow_mut();
                answers.pop_front().expect("an answer for each question")
            };
            let log = |step: &str, row| self.log.borrow_mut().push((step.to_owned(), row));
            readopt_over(&self.ctx, "studio", || self.link.get(), ask, log).await;
        }

        /// A tab of the host's session as a saved layout restores it in the background.
        async fn restore(&self, tab: &str, file: &str) {
            let args = Acquire {
                win: 6,
                tab: tab.into(),
                device: Some("studio".into()),
                session_path: Some(file.into()),
                cwd: "/host/work".into(),
                kind: "agent".into(),
                defer_start: true,
                ..Default::default()
            };
            assert!(self.ctx.acquire(args, None).await.unwrap().0);
        }

        /// This window's tabs in order: the id, the host's session and the status.
        fn tabs(&self) -> Vec<(String, Option<String>, String)> {
            self.ctx.with(|p| {
                let rows = p.shown_in(6).into_iter();
                rows.map(|e| (e.tab_id.clone(), e.session_file.clone(), e.status.clone()))
                    .collect()
            })
        }

        fn sessions(&self) -> Vec<String> {
            self.tabs().into_iter().filter_map(|tab| tab.1).collect()
        }

        fn in_front(&self) -> Option<String> {
            self.ctx
                .with(|p| p.active_by_window.get(&6).map(ToString::to_string))
        }
    }

    fn working(rtab: &str) -> Value {
        json!({"rtab":rtab, "formerRtabs":[], "sessionPath":format!("/host/sessions/{rtab}.jsonl"),
            "cwd":"/host/work", "kind":"agent", "state":"running"})
    }

    async fn launched() {
        crate::pool::desktop_resume::launch().await.unwrap();
    }

    #[tokio::test]
    async fn kept_promotion_reuses_the_restored_tab_and_its_position() {
        let (_home, device) = Device::open();
        launched().await;
        device.restore("back", "momo-pending-home").await;
        device.restore("side", "momo-pending-side").await;
        device.ctx.with(|p| {
            let entry = p.entry_mut("back").unwrap();
            entry.former = Some(("momo-pending-home".into(), vec!["original".into()]));
            entry.resume_handle = Some(crate::agent::ResumeHandle::new(
                crate::agent::BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex),
                "momo-pending-home",
            ));
        });
        let mut kept = working("original");
        kept["sessionPath"] = json!("thread_home");
        device.online(json!([kept])).await;
        assert_eq!(device.sessions(), ["thread_home", "momo-pending-side"]);
        let tabs = device.tabs();
        assert_eq!(tabs[1].0, "back");
        assert_eq!(tabs[1].2, "starting");
        device.online(json!([kept])).await;
        assert_eq!(device.tabs(), tabs);
        device.ctx.with(|p| {
            let status = p.tab_status(p.entry("back").unwrap(), "/host/work");
            assert_eq!(status["previousPendingId"], "momo-pending-home");
            assert_eq!(status["resumeHandle"]["nativeId"], "thread_home");
            for file in ["momo-pending-home", "thread_home"] {
                assert_eq!(p.owner_entry(Some("studio"), file).unwrap().tab_id, "back");
            }
        });
        assert_eq!(device.in_front().as_deref(), Some("held"));
        assert_eq!(device.ctx.former_tab_ids("back"), ["original"]);
    }

    #[tokio::test]
    async fn a_background_tab_the_layout_kept_attaches_to_its_hosts_running_turn() {
        let (_home, device) = Device::open();
        launched().await;
        device.restore("back", "/host/sessions/child.jsonl").await;
        assert_eq!(device.tabs()[1].2, "asleep");
        device.online(json!([working("child")])).await;
        let tabs = device.tabs();
        assert_eq!(tabs.len(), 2, "no second tab on the session: {tabs:?}");
        assert_eq!(tabs[1].0, "back");
        assert_eq!(tabs[1].2, "starting");
        assert_eq!(device.in_front().as_deref(), Some("held"));
        let row = json!({"device":"studio", "rtab":"child", "formerRtabs":[], "session":"child.jsonl",
            "state":"running", "tab":"back", "held":true});
        assert_eq!(device.log.take(), [("readopt".to_owned(), row)]);

        // It runs now: the next time the host's link comes up there is nothing to do.
        device.online(json!([working("child")])).await;
        assert_eq!(device.tabs(), tabs);
        assert!(device.log.take().is_empty());
    }

    #[tokio::test]
    async fn a_hosts_tab_the_layout_lost_opens_behind_the_others_under_its_old_ids() {
        let (_home, device) = Device::open();
        launched().await;
        device.restore("mine", "/host/sessions/mine.jsonl").await;
        device.ctx.start_tab("mine").await.unwrap();
        let before = device.tabs();
        let mut lost = working("lost");
        lost["formerRtabs"] = json!(["older"]);
        lost["state"] = json!("asking");
        lost["title"] = json!("Long job");
        device.online(json!([working("mine"), lost])).await;
        let tabs = device.tabs();
        assert_eq!(tabs[..2], before[..], "the tabs here keep their order");
        assert_eq!(tabs.len(), 3);
        let (tab, file, status) = &tabs[2];
        assert_eq!(file.as_deref(), Some("/host/sessions/lost.jsonl"));
        assert_eq!(status, "starting");
        assert_eq!(device.in_front().as_deref(), Some("held"));
        assert_eq!(device.ctx.former_tab_ids(tab), ["lost", "older"]);
        device.ctx.with(|p| {
            let entry = p.entry(tab).unwrap();
            assert_eq!(entry.device.as_deref(), Some("studio"));
            assert_eq!(entry.title, Some(Some("Long job".into())));
            assert!(
                entry.agent_opened,
                "off the strip until the person shows it"
            );
        });
        let row = json!({"device":"studio", "rtab":"lost", "formerRtabs":["older"], "session":"lost.jsonl",
            "state":"asking", "tab":tab});
        assert_eq!(device.log.take(), [("readopt".to_owned(), row)]);
    }

    #[tokio::test]
    async fn a_hosts_tab_in_a_window_with_none_in_front_does_not_take_the_front() {
        let (_home, device) = Device::open();
        launched().await;
        device.ctx.with(|p| {
            p.active_by_window.remove(&6);
            p.visible_by_window.remove(&6);
        });
        device.online(json!([working("lost")])).await;
        assert_eq!(device.sessions(), ["/host/sessions/lost.jsonl"]);
        assert_eq!(device.in_front(), None);
    }

    #[tokio::test]
    async fn overlapping_answers_open_a_hosts_tab_once() {
        let (_home, device) = Device::open();
        launched().await;
        tokio::join!(
            device.online(json!([working("lost"), working("lost")])),
            device.online(json!([working("lost")])),
        );
        assert_eq!(device.asked.get(), 2);
        assert_eq!(device.sessions(), ["/host/sessions/lost.jsonl"]);
        assert_eq!(device.log.take().len(), 1);
    }

    #[tokio::test]
    async fn a_session_a_page_is_opening_gets_no_second_tab() {
        let (_home, device) = Device::open();
        launched().await;
        let file = "/host/sessions/lost.jsonl";
        let gate = device.ctx.open_gate(Some("studio"), file);
        let page = async {
            let _opening = gate.lock().await;
            for _ in 0..5 {
                tokio::task::yield_now().await;
            }
            assert_eq!(device.asked.get(), 1, "the host has answered meanwhile");
            assert!(device.sessions().is_empty());
            device.restore("page", file).await;
            device.ctx.start_tab("page").await.unwrap();
        };
        tokio::join!(page, device.online(json!([working("lost")])));
        assert_eq!(device.sessions(), [file]);
        assert!(device.log.take().is_empty());
    }

    #[tokio::test]
    async fn a_host_back_before_the_saved_tabs_waits_for_them() {
        let (_home, device) = Device::open();
        let restore = async {
            for _ in 0..5 {
                tokio::task::yield_now().await;
            }
            assert_eq!(device.asked.get(), 0, "the saved tabs are not here yet");
            device.restore("back", "/host/sessions/child.jsonl").await;
            launched().await;
        };
        tokio::join!(device.online(json!([working("child")])), restore);
        let tabs = device.tabs();
        assert_eq!(tabs.len(), 2, "{tabs:?}");
        assert_eq!(
            (tabs[1].0.as_str(), tabs[1].2.as_str()),
            ("back", "starting")
        );
    }

    #[tokio::test]
    async fn an_answer_of_a_link_that_is_gone_brings_nothing_back() {
        let (_home, device) = Device::open();
        launched().await;
        device.next_link.set(Some(None));
        device.online(json!([working("old")])).await;
        assert_eq!(device.asked.get(), 1);
        assert!(device.sessions().is_empty());
        // Replaced while the host answered: the new link is asked, and only its answer counts.
        device.link.set(Some(2));
        device.next_link.set(Some(Some(3)));
        let answers = [json!([working("old")]), json!([working("new")])];
        let answers = answers.map(|tabs| Ok(json!({"tabs":tabs})));
        device.answers.borrow_mut().extend(answers);
        device.ask().await;
        assert_eq!(device.asked.get(), 3);
        assert_eq!(device.sessions(), ["/host/sessions/new.jsonl"]);
    }

    #[tokio::test]
    async fn a_hosts_tab_closed_here_stays_closed_until_it_is_opened_again() {
        let (_home, device) = Device::open();
        launched().await;
        // Never started, so its host does not hear of the close.
        let file = "/host/sessions/shut.jsonl";
        device.restore("shut", file).await;
        device.ctx.release("shut").await.unwrap();
        device
            .online(json!([working("shut"), working("lost")]))
            .await;
        assert_eq!(device.sessions(), ["/host/sessions/lost.jsonl"]);

        // Nor after a relaunch, whose own book starts empty.
        reset();
        device.online(json!([working("shut")])).await;
        assert_eq!(device.sessions(), ["/host/sessions/lost.jsonl"]);

        // Opened again and then lost by the layout without a close: the person's again.
        device.restore("again", file).await;
        device.ctx.on_running_change().await.unwrap();
        device.ctx.with(|p| p.quitting = true);
        device.ctx.release("again").await.unwrap();
        device.ctx.with(|p| p.quitting = false);
        reset();
        device.online(json!([working("shut")])).await;
        assert_eq!(device.sessions(), ["/host/sessions/lost.jsonl", file]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_host_that_is_still_starting_is_asked_again_on_the_same_link() {
        let (_home, device) = Device::open();
        launched().await;
        let starting = json!({"tabs":[], "pending":true});
        device.answers.borrow_mut().push_back(Ok(starting));
        device.online(json!([working("lost")])).await;
        assert_eq!(device.asked.get(), 2);
        assert_eq!(device.sessions(), ["/host/sessions/lost.jsonl"]);
    }

    #[tokio::test]
    async fn a_hosts_tab_closed_before_its_file_was_known_stays_closed() {
        let (_home, device) = Device::open();
        launched().await;
        let open = async |tab: &str, file: Option<&str>| {
            let args = Acquire {
                win: 6,
                tab: tab.into(),
                device: Some("studio".into()),
                session_path: file.map(str::to_owned),
                former_ids: file.map(|_| vec!["older".into()]),
                cwd: "/host/work".into(),
                kind: "agent".into(),
                fresh: file.is_none(),
                defer_start: true,
                ..Default::default()
            };
            assert!(device.ctx.acquire(args, None).await.unwrap().0);
        };
        open("fresh", None).await;
        open("provisional", Some("momo-pending-1")).await;
        device.ctx.release("fresh").await.unwrap();
        device.ctx.release("provisional").await.unwrap();
        let tabs = json!([
            working("fresh"),
            working("provisional"),
            working("older"),
            working("lost")
        ]);
        // Also after a relaunch, whose own book starts empty.
        reset();
        device.online(tabs).await;
        assert_eq!(device.sessions(), ["/host/sessions/lost.jsonl"]);

        // The person opened its session again: the host knows it by that tab now, and the old id only as a former one.
        let mut again = working("again");
        again["formerRtabs"] = json!(["fresh"]);
        device.online(json!([again])).await;
        assert_eq!(
            device.sessions(),
            ["/host/sessions/lost.jsonl", "/host/sessions/again.jsonl"]
        );
    }

    #[tokio::test]
    async fn a_session_deleted_here_or_a_quit_brings_no_hosts_tab_back() {
        let (_home, device) = Device::open();
        launched().await;
        let deleted = "/host/sessions/readopt-deleted.jsonl";
        crate::sessions::deleted::add_of(deleted, Some("studio"), None);
        let tabs = json!([working("readopt-deleted"), working("lost")]);
        device.ctx.with(|p| p.quitting = true);
        device.online(tabs.clone()).await;
        assert!(device.sessions().is_empty());
        device.ctx.with(|p| p.quitting = false);
        device.online(tabs).await;
        assert_eq!(device.sessions(), ["/host/sessions/lost.jsonl"]);
    }

    #[tokio::test]
    async fn only_a_host_that_fails_to_answer_is_logged_and_unreadable_tabs_are_left_out() {
        let (_home, device) = Device::open();
        launched().await;
        let fault = |code: &'static str, message: &str| Err(Fault::new(code, message));
        for answer in [
            fault("remote_offline", "Studio is offline"),
            fault("remote_unknown_device", "The device is not paired"),
            fault("unsupported", "Unknown method"),
            fault("port_error", "[unsupported] Unknown method"),
            Ok(Value::Null),
        ] {
            device.answers.borrow_mut().push_back(answer);
            device.ask().await;
        }
        let with = |key: &str, value: Value| {
            let mut tab = working("odd");
            tab[key] = value;
            tab
        };
        let odd = json!([
            with("rtab", json!("")),
            with("sessionPath", json!("")),
            with("sessionPath", Value::Null),
            with("kind", json!("shell")),
            with("state", json!("done")),
            "not a tab",
        ]);
        device.online(odd).await;
        assert!(device.sessions().is_empty());
        assert!(device.log.take().is_empty());
        device
            .answers
            .borrow_mut()
            .push_back(fault("port_error", "boom"));
        device.ask().await;
        let row = json!({"device":"studio", "error":"boom"});
        assert_eq!(device.log.take(), [("readopt-failed".to_owned(), row)]);
    }
}
