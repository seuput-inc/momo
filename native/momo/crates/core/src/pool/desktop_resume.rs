//! Local owner for the turn-resume and connectivity machines. The pool owns the live
//! lanes. Only the machine derives markers and decides which interrupted turns continue.
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::state::{Ctx, Entry, Pool, R};
use super::{DESKTOP, ctx_of, desktop_control, desktop_gui, no_desktop, peer, windows::Acquire};
use crate::hub::{self, Outcome};
use crate::remote::devices::tab::RemoteTab;
use crate::resume::{CONNECTIVITY_KIND, RESUME_KIND};
use crate::server::Fault;

const RESUME: u64 = 6;
const NETWORK: u64 = 7;

#[derive(Default)]
struct Owner {
    profile: PathBuf,
    link: bool,
    /// Set once the launch has its windows and their saved tabs back.
    launched: tokio::sync::watch::Sender<bool>,
    /// Set once the launch has given its markers' turns their tabs back.
    revived: tokio::sync::watch::Sender<bool>,
    /// The machine's last `setAwaiting` for a tab while the pool has not applied it, and how many are on their way.
    awaiting: HashMap<String, (bool, usize)>,
    /// The launch markers of paired devices' turns, which name the device's own tab (`rtab`) for `open_tab`.
    peers: Vec<Value>,
    /// Each tab's turn at the last `sync`: `true` while one runs, else the number of the last one that ended.
    turns: HashMap<String, Value>,
    listeners: HashMap<u64, u64>,
    pending: HashMap<u64, oneshot::Sender<Value>>,
    timers: HashMap<(u64, u64), oneshot::Sender<()>>,
    saved: Option<Vec<u8>>,
}

thread_local! {
    static OWNER: RefCell<Owner> = RefCell::default();
}

pub(super) fn open(profile: PathBuf, link: bool) -> R<()> {
    open_with(profile, link, hub::Local { ask, push })
}

fn open_with(profile: PathBuf, link: bool, owner: hub::Local) -> R<()> {
    OWNER.with_borrow_mut(|o| {
        *o = Owner {
            profile,
            link,
            ..Default::default()
        }
    });
    hub::open_local(&CONNECTIVITY_KIND, NETWORK, &json!({}), owner)?;
    hub::open_local(
        &RESUME_KIND,
        RESUME,
        &json!({
            "delays":retry_delays_ms(),
            "limitLookMs":waits("MOMO_LIMIT_LOOK_MS", &[600_000.0])[0],
            "quotaFallbackMs":900000,"commandTimeoutMs":120000,"launchAttempts":3
        }),
        owner,
    )
}

/// How long a cut-off turn or a failed memory start waits before each try.
pub(crate) fn retry_delays_ms() -> Vec<u64> {
    waits("MOMO_RETRY_DELAYS_MS", &[30_000.0, 120_000.0, 600_000.0])
        .into_iter()
        .map(|ms| ms.ceil() as u64)
        .collect()
}

/// The waits e2e runs shorten (comma-separated milliseconds). Anything unusable keeps the default.
fn waits(name: &str, default: &[f64]) -> Vec<f64> {
    parse_waits(std::env::var(name).ok().as_deref(), default)
}

fn parse_waits(raw: Option<&str>, default: &[f64]) -> Vec<f64> {
    raw.unwrap_or_default()
        .split(',')
        .map(|ms| ms.trim().parse().ok())
        .map(|ms| ms.filter(|ms: &f64| ms.is_finite() && *ms > 0.0))
        .collect::<Option<_>>()
        .unwrap_or_else(|| default.to_vec())
}

async fn call(id: u64, method: &str, value: Value) -> R<Value> {
    let kind = if id == NETWORK {
        &CONNECTIVITY_KIND
    } else {
        &RESUME_KIND
    };
    let params = serde_json::value::to_raw_value(&value).map_err(Fault::internal)?;
    match (kind.call)(id, method, &params) {
        Outcome::Now(result) => result,
        Outcome::Later(future) => future.await,
    }
}

pub(super) async fn peer_step(ctx: &Ctx, method: &str, tab: &str) -> R<Value> {
    call(RESUME, method, json!({"env":env(ctx,tab).await?,"tab":tab})).await
}

pub(super) fn enabled() -> R<bool> {
    let prefs = OWNER.with_borrow(|o| o.profile.join("prefs.json"));
    Ok(crate::prefs::get(&prefs.to_string_lossy(), "resumeInterrupted")? != Some(json!(false)))
}

fn frozen(ctx: &Ctx) -> bool {
    ctx.with(|p| p.quitting || p.desktop.as_ref().is_some_and(|d| !d.saving))
}

/// A restart must leave a marked worker's checkout for its continuation.
pub(super) fn marked_tabs() -> HashSet<String> {
    OWNER.with_borrow(|o| {
        o.saved
            .as_deref()
            .and_then(|bytes| serde_json::from_slice::<Vec<Value>>(bytes).ok())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|row| row["tab"].as_str().map(str::to_owned))
            .collect()
    })
}

async fn env(ctx: &Ctx, tab: &str) -> R<Value> {
    let mut facts = ctx.resume_facts().await?;
    // A device tab may still be resolving its folder. Its host owns resumption.
    if let Some(rows) = facts.as_array_mut() {
        rows.retain(|row| row["device"].is_null());
        for row in rows {
            if let Some((device, _)) = row["tabId"].as_str().and_then(peer::owner) {
                row["peer"] = json!(device);
            }
            // The pool hears a wait's start and end a step later than the machine decided it. Read before that,
            // a wait that is over would be marked again.
            if let Some(awaiting) = row["tabId"]
                .as_str()
                .and_then(|tab| OWNER.with_borrow(|o| Some(o.awaiting.get(tab)?.0)))
            {
                row["awaitingConnection"] = json!(awaiting);
            }
        }
    }
    let fact = facts
        .as_array()
        .and_then(|fs| fs.iter().find(|f| f["tabId"] == tab));
    let now = momo_base::clock::now_ms();
    let online = call(NETWORK, "online", json!({})).await?;
    let wait = call(NETWORK, "shouldWait", json!({"now":now})).await?;
    Ok(
        json!({"enabled":enabled()?, "frozen":frozen(ctx), "now":now, "facts":facts,"fact":fact,
        "online":online,"shouldWait":wait}),
    )
}

/// Waits until the launch has its windows and their saved tabs back; false when this desktop ends before.
pub(super) async fn restored() -> bool {
    let mut launched = OWNER.with_borrow(|o| o.launched.subscribe());
    launched.wait_for(|launched| *launched).await.is_ok()
}

/// Waits until the launch has given the interrupted turns their tabs back; false when this desktop ends before.
pub(super) async fn revived() -> bool {
    let mut revived = OWNER.with_borrow(|o| o.revived.subscribe());
    revived.wait_for(|revived| *revived).await.is_ok()
}

pub(super) async fn launch() -> R<()> {
    if OWNER.with_borrow(|o| o.launched.send_replace(true)) {
        return Ok(());
    }
    let launched = relaunch().await;
    // A launch that failed gives no more tabs back either: nobody waits for it.
    OWNER.with_borrow(|o| o.revived.send_replace(true));
    launched
}

async fn relaunch() -> R<()> {
    // Feed the initial link as an edge so an offline start arms recovery
    // even if the renderer misses the first online event.
    if !OWNER.with_borrow(|o| o.link) {
        call(NETWORK, "report", json!({"online":false, "isOnline":false})).await?;
    }
    call(RESUME, "launch", json!({})).await.map(|_| ())
}

pub(super) async fn sync(ctx: &Ctx) -> R<()> {
    if !frozen(ctx) {
        peer::forget_reopened(ctx);
        let mut env = env(ctx, "").await?;
        if let Some(started) = missed_start(&env) {
            call(RESUME, "sync", json!({"env":started})).await?;
            // That turn can have ended a wait the facts read before it still show.
            env = self::env(ctx, "").await?;
        }
        call(RESUME, "sync", json!({"env":env})).await?;
    }
    Ok(())
}

/// The facts as they stood when a turn started that has already ended. The pool syncs once per batch of a tab's
/// events, and a short turn starts and ends within one, but the machine ends a launch marker and a held wait at a
/// turn's start: without it the marker of a turn that went on would stay in the file and continue it again.
fn missed_start(env: &Value) -> Option<Value> {
    let facts = env["facts"].as_array()?;
    let turns = facts.iter().filter_map(|fact| {
        let turn = match &fact["running"] {
            Value::Bool(true) => json!(true),
            _ => fact["lastRun"]["id"].clone(),
        };
        Some((fact["tabId"].as_str()?.to_owned(), turn))
    });
    let turns: HashMap<_, _> = turns.collect();
    let before = OWNER.with_borrow_mut(|o| std::mem::replace(&mut o.turns, turns.clone()));
    let missed = |tab: &str| {
        turns[tab].is_number()
            && before
                .get(tab)
                .is_none_or(|turn| *turn != true && *turn != turns[tab])
    };
    if !turns.keys().any(|tab| missed(tab)) {
        return None;
    }
    let mut env = env.clone();
    for fact in env["facts"].as_array_mut()? {
        if fact["tabId"].as_str().is_some_and(missed)
            && let Some(fact) = fact.as_object_mut()
        {
            fact.insert("running".into(), json!(true));
            fact.remove("lastRun");
            fact.remove("retry");
        }
    }
    Some(env)
}

pub(super) async fn status(ctx: &Ctx, tab: &str) -> R<()> {
    let Some((seq, status, held, needs_account)) = ctx.with(|p| {
        p.entry(tab)
            .map(|e| (e.seq, e.status.clone(), e.session_held, e.needs_account()))
    }) else {
        return Ok(());
    };
    let listeners = OWNER.with_borrow(|o| {
        o.listeners
            .iter()
            .filter_map(|(&k, &v)| (v == seq).then_some(k))
            .collect::<Vec<_>>()
    });
    for listener in listeners {
        call(
            RESUME,
            "status",
            json!({"listener":listener,"status":status,"sessionHeld":held,"needsAccount":needs_account}),
        )
        .await?;
    }
    Ok(())
}

/// The tab's omp failed (unless another omp still holds its session: the tab opens it by itself once that one lets go)
/// or exited: no status comes from it by itself any more.
fn ended(e: &Entry) -> bool {
    let payload = e
        .local_status
        .as_ref()
        .and_then(|s| s["status"].as_str())
        .unwrap_or(&e.status);
    payload == "exited" || (payload == "error" && !e.session_held)
}

fn marker_file() -> PathBuf {
    OWNER.with_borrow(|o| o.profile.join("interrupted-turns.json"))
}

fn store(markers: &Value) -> R<()> {
    let mut rows = markers.as_array().cloned().unwrap_or_default();
    for row in rows.iter_mut().filter(|row| row["peer"].is_string()) {
        if let Some((_, rtab)) = row["tab"].as_str().and_then(peer::owner) {
            row["rtab"] = json!(rtab);
        }
    }
    let bytes = serde_json::to_vec(&rows).map_err(Fault::internal)?;
    if OWNER.with_borrow(|o| o.saved.as_ref() == Some(&bytes)) {
        return Ok(());
    }
    crate::disk::saves::write_kept(&marker_file(), &bytes, Some(0o600), 0o700)?;
    OWNER.with_borrow_mut(|o| o.saved = Some(bytes));
    Ok(())
}

async fn open_tab(ctx: &Ctx, m: &Value) -> R<Value> {
    // A paired device's turn goes on in the device's own tab here, never in a window of this computer.
    let device = m["peer"].as_str().map(|device| {
        let rtab = OWNER.with_borrow(|o| {
            let row = o
                .peers
                .iter()
                .find(|row| row["peer"] == device && row["sessionPath"] == m["sessionPath"])?;
            row["rtab"].as_str().map(str::to_owned)
        });
        let rtab = rtab.or_else(|| m["tab"].as_str().map(str::to_owned));
        (device.to_owned(), rtab.unwrap_or_default())
    });
    let win = if device.is_some() {
        Some(peer::HOST)
    } else {
        ctx.with(|p| p.desktop.as_ref()?.published.first().copied())
    };
    let Some(win) = win else {
        return Ok(Value::Null);
    };
    let tab = ctx.with(Pool::mint_tab_id);
    // A crash can leave a marker ahead of the last saved layout. Accept only
    // the same binding fields and ids that a layout restore validates.
    let binding = m["workerBinding"].as_object().map(|binding| {
        Value::Object(super::layout::parse_bindings(
            binding,
            m["sessionPath"].as_str(),
            None,
        ))
    });
    if let Some(path) = binding
        .as_ref()
        .and_then(|b| b["worktree"]["path"].as_str())
        && !tokio::fs::metadata(path)
            .await
            .is_ok_and(|meta| meta.is_dir())
    {
        return Err(Fault::new(
            "missing_worktree",
            format!("Worker checkout is missing or inaccessible at {path}."),
        ));
    }
    let args = Acquire {
        win,
        tab: tab.clone(),
        agent_opened: device.is_none(),
        cwd: m["cwd"].as_str().unwrap_or_default().to_owned(),
        session_path: m["sessionPath"].as_str().map(str::to_owned),
        kind: m["kind"].as_str().unwrap_or("agent").to_owned(),
        backend: serde_json::from_value(m["backend"].clone()).ok(),
        resume_handle: serde_json::from_value(m["resumeHandle"].clone()).ok(),
        ..Default::default()
    };
    if let Some(key) = device {
        return Ok(json!(
            Box::pin(peer::revive(ctx, key, args, binding.as_ref())).await?
        ));
    }
    Ok(json!(
        Box::pin(ctx.acquire(args, binding.as_ref()))
            .await?
            .0
            .then_some(tab)
    ))
}

/// A removed checkout can be replaced by an empty folder or a different
/// branch. Never replay the interrupted worker into that directory.
async fn check_worker_checkout(ctx: &Ctx, tab: &str) -> R<()> {
    use crate::git::{project::default_git_runner, run::Git};
    let Some((session, tree)) = ctx.with(|pool| {
        let e = pool
            .entry(tab)
            .filter(|e| e.device.is_none() && !e.hosted_view)?;
        Some((e.session_file.clone()?, e.worktree.clone()?))
    }) else {
        return Ok(());
    };
    let (Some(path), Some(branch)) = (tree["path"].as_str(), tree["branch"].as_str()) else {
        return Ok(());
    };
    let Ok(control) = crate::agentctl::service::instance(desktop_control::PORT) else {
        return Ok(());
    };
    if control.items().bound_worker(None, Some(&session)).is_none() {
        return Ok(());
    }
    let runner = default_git_runner()
        .await
        .ok_or_else(|| Fault::new("git_missing", "Git is unavailable"))?;
    let git = Git::new(runner, crate::server::Scope::detached());
    if !tokio::fs::try_exists(std::path::Path::new(path).join(".git"))
        .await
        .unwrap_or(false)
        || git
            .text(path, &["rev-parse", "--abbrev-ref", "HEAD"])
            .await?
            .trim()
            != branch
    {
        return Err(Fault::new(
            "missing_worktree",
            format!("Expected worker branch {branch} is unavailable at {path}."),
        ));
    }
    Ok(())
}

async fn command(ctx: &Ctx, item: &Value) -> R<Value> {
    let tab = if let Some(seq) = item["sidecar"].as_u64() {
        // A detached entry can already have a different tab reusing its id.
        ctx.with(|p| {
            p.entries
                .iter()
                .find(|e| e.seq == seq)
                .map(|e| e.tab_id.clone())
        })
    } else if let Some(tab) = item["tab"].as_str() {
        ctx.start_tab(tab).await?.then(|| tab.to_owned())
    } else {
        None
    };
    let Some(tab) = tab else {
        return Ok(json!({"none":true}));
    };
    if !ctx.with(|p| p.entry(&tab).is_some_and(|e| e.local_lane.is_some())) {
        return Ok(json!({"none":true}));
    }
    let timeout = item["timeoutMs"]
        .as_f64()
        .map(|ms| Duration::from_millis(ms as u64))
        .unwrap_or(crate::sidecar::COMMAND_TIMEOUT);
    let result = match item["command"]["type"].as_str() {
        Some("restore_interrupted" | "retry" | "get_settings" | "get_usage" | "set_goal") => {
            Box::pin(desktop_gui::page(
                ctx,
                &tab,
                &json!({"command":item["command"], "timeoutMs":timeout.as_millis()}),
            ))
            .await
        }
        _ => {
            Box::pin(desktop_control::command(
                ctx,
                &tab,
                item["command"].clone(),
                timeout,
            ))
            .await
        }
    };
    Ok(match result {
        Ok(response) => json!({"response":response}),
        Err(e) => json!({"error":e.message,"text":e.message,"timeout":e.code=="timeout"}),
    })
}

/// The host holds a paired device tab's wait, scheduled retry and cut-off turn: the person's Cancel, Continue or
/// Dismiss here goes there, and one that cannot reach it fails instead of only clearing this computer's row.
async fn host_wait(ctx: &Ctx, tab: &str, op: &str) -> R<()> {
    let Some(host) = ctx.with(|p| p.entry(tab)?.remote_tab()) else {
        return Err(Fault::new(
            "remote_offline",
            "The device running this tab is offline",
        ));
    };
    tell_host(&host, op).await
}

async fn tell_host(host: &std::sync::Arc<RemoteTab>, op: &str) -> R<()> {
    match op {
        "cancel" => host.cancel_host_wait().await,
        "continue" => host.continue_host_cut().await,
        _ => host.dismiss_host_cut().await,
    }
    .map_err(|error| Fault::new(error.code, error.message))
}

fn ask(_id: u64, q: &str, item: Value) -> hub::LocalFuture<R<Value>> {
    let q = q.to_owned();
    Box::pin(async move {
        let ctx = ctx_of(DESKTOP).ok_or_else(no_desktop)?;
        let tab = item["tab"].as_str().unwrap_or_default();
        match q.as_str() {
            "launchRead" => {
                let file = marker_file();
                let rows = crate::disk::saves::waiting_content(&file)
                    .or_else(|| std::fs::read(file).ok())
                    .and_then(|bytes| serde_json::from_slice::<Vec<Value>>(&bytes).ok())
                    .unwrap_or_default();
                let peers = rows.iter().filter(|m| m["peer"].is_string());
                OWNER.with_borrow_mut(|o| o.peers = peers.cloned().collect());
                Ok(json!({"enabled":enabled()?,"markers":rows}))
            }
            "look" | "settled" => env(&ctx, tab).await,
            "hostWait" => {
                if ctx.with(|p| p.entry(tab).is_some_and(|e| e.device.is_some())) {
                    host_wait(&ctx, tab, item["op"].as_str().unwrap_or_default()).await?;
                    return Ok(json!({"handled":true}));
                }
                Ok(json!({"handled":false,"env":env(&ctx,tab).await?}))
            }
            "noteStopped" => ctx.note_stopped(tab).await.map(|_| Value::Null),
            "tabForSession" if item["peer"].is_null() => Ok(ctx
                .session_owner(item["session"].as_str().unwrap_or_default(), None)["tabId"]
                .clone()),
            // `open_tab` finds the tab that shows a device's session, or opens the device's own.
            "tabForSession" => Ok(Value::Null),
            "openTab" => open_tab(&ctx, &item["marker"]).await,
            "resumeRank" => Ok(Value::Array(
                item["tabs"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(|t| json!(ctx.resume_rank(t)))
                    .collect(),
            )),
            "canonical" => Ok(Value::Array(
                item["paths"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(|p| json!(std::fs::canonicalize(p).unwrap_or_else(|_| p.into())))
                    .collect(),
            )),
            "startTab" => {
                if item["relaunch"] == true {
                    check_worker_checkout(&ctx, tab).await?;
                }
                // A try after a failed one: an omp that failed or exited stays down by itself, so it starts again as
                // the person's Restart starts it. A tab with no account to run on would only fail again.
                let revive = (item["revive"] == true)
                    .then(|| {
                        ctx.with(|p| {
                            let e = p.entry(tab).filter(|e| ended(e) && !e.needs_account())?;
                            Some(e.session_file.clone())
                        })
                    })
                    .flatten();
                if let Some(file) = revive {
                    ctx.start_or_restart(tab, "restart", file).await?;
                }
                // A tab `start_tab` refuses for want of an account is answered as such: its continuation gives up
                // at once instead of waiting for an omp that cannot come up.
                let started = ctx.start_tab(tab).await?;
                Ok(ctx.with(|p| {
                    let Some(e) = p.entry(tab).filter(|e| started || e.needs_account()) else {
                        return Value::Null;
                    };
                    let payload = e.local_status.as_ref()
                        .and_then(|s|s["status"].as_str()).unwrap_or(&e.status);
                    let needs_account = e.needs_account();
                    let listener = item["listener"].as_u64()
                        .filter(|_| e.status!="ready" && !ended(e) && !needs_account);
                    if let Some(key) = listener {
                        OWNER.with_borrow_mut(|o|o.listeners.insert(key,e.seq));
                    }
                    json!({"sidecar":e.seq,"status":e.status,"payloadStatus":payload,"sessionHeld":e.session_held,
                        "needsAccount":needs_account,"rpc":e.local_lane.is_some(),"listening":listener.is_some()})
                }))
            }
            "command" => command(&ctx, &item).await,
            "verify" => {
                let result = call(
                    NETWORK,
                    "verify",
                    json!({"host":item["host"],"isOnline":link_online().await}),
                )
                .await?;
                let token = result.as_u64().ok_or_else(no_desktop)?;
                let (tx, rx) = oneshot::channel();
                OWNER.with_borrow_mut(|o| o.pending.insert(token, tx));
                rx.await.map_err(Fault::internal)
            }
            "isOnline" => Ok(json!(link_online().await)),
            "probe" => probe(item["host"].as_str().unwrap_or("example.com")).await,
            _ => Err(Fault::new(
                "unsupported",
                format!("Unknown resume request {q}"),
            )),
        }
    })
}

// Startup uses the link state supplied by the shell. Only a later network
// failure or recovery attempt asks again, never a window waiting for startup.
async fn link_online() -> bool {
    if let Ok(Ok(link)) = tokio::time::timeout(
        Duration::from_secs(2),
        crate::ipc::shell_request::<bool>("net.online", &json!({})),
    )
    .await
    {
        OWNER.with_borrow_mut(|o| o.link = link);
    }
    OWNER.with_borrow(|o| o.link)
}

async fn probe(host: &str) -> R<Value> {
    if std::env::var_os("MOMO_TEST_MOMO_HOME").is_some_and(|home| !home.is_empty())
        && std::env::var("MOMO_TEST_UNREACHABLE").as_deref() == Ok("1")
    {
        return Ok(json!(false));
    }
    let proxy = if let Some(tools) = crate::tools::active_instance() {
        tools
            .proxy()
            .await
            .url
            .and_then(|s| url::Url::parse(&s).ok())
    } else {
        None
    };
    let (host, port) = proxy
        .as_ref()
        .and_then(|url| Some((url.host_str()?, url.port_or_known_default().unwrap_or(1080))))
        .unwrap_or((host, 443));
    let ips = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::net::lookup_host((host, port)),
    )
    .await;
    let Ok(Ok(mut ips)) = ips else {
        return Ok(json!(false));
    };
    let Some(first) = ips.next() else {
        return Ok(json!(false));
    };
    let second = ips
        .find(|addr| addr.is_ipv4() != first.is_ipv4())
        .map(|addr| addr.ip());
    hub::call_desktop(
        "resume.probe",
        json!({"first":first.ip(),"second":second,"port":port,"timeoutMs":5000}),
    )
    .await
}

fn continuation_failed(item: &Value) {
    let (Some(ctx), Some(session), Some(started_at), Some(reason)) = (
        ctx_of(DESKTOP),
        item["session"].as_str(),
        item["startedAt"].as_f64(),
        item["error"].as_str(),
    ) else {
        return;
    };
    if frozen(&ctx) {
        return;
    }
    let failure = ctx.with(|pool| {
        let entry = pool.entry(item["tab"].as_str()?)?;
        if entry.session_file.as_deref() != Some(session) {
            return None;
        }
        entry.failure.as_ref()?["message"]
            .as_str()
            .map(str::to_owned)
    });
    if let Ok(control) = crate::agentctl::service::instance(desktop_control::PORT)
        && let Err(error) =
            control.worker_resume_failed(session, started_at, failure.as_deref().unwrap_or(reason))
    {
        eprintln!("[resume] could not record worker failure: {error}");
    }
}

fn push(id: u64, item: Value) {
    let timer = item["timer"].as_u64().unwrap_or_default();
    let listener = item["listener"].as_u64().unwrap_or_default();
    match item["k"].as_str() {
        Some("continuationFailed") => continuation_failed(&item),
        Some("log" | "warn") => crate::tools::desktop_log(
            "turn-resume",
            item["message"].as_str().unwrap_or_default(),
            &item["details"],
        ),
        Some("storeWrite") => {
            if let Some(ctx) = ctx_of(DESKTOP)
                && !frozen(&ctx)
                && let Err(e) = store(&item["markers"])
            {
                eprintln!("[resume] {}", e.message);
            }
        }
        Some("listen") => {
            if let Some(seq) = item["sidecar"].as_u64() {
                OWNER.with_borrow_mut(|o| o.listeners.insert(listener, seq));
            }
        }
        Some("unlisten") => {
            OWNER.with_borrow_mut(|o| o.listeners.remove(&listener));
        }
        Some("done") if id == NETWORK => {
            if let Some(token) = item["token"].as_u64()
                && let Some(tx) = OWNER.with_borrow_mut(|o| o.pending.remove(&token))
            {
                let _ = tx.send(item["value"].clone());
            }
        }
        Some("schedule") => {
            let ms = item["ms"].as_f64().unwrap_or_default() as u64;
            let (tx, rx) = oneshot::channel();
            OWNER.with_borrow_mut(|o| o.timers.insert((id, timer), tx));
            hub::spawn(async move {
                if tokio::time::timeout(Duration::from_millis(ms), rx)
                    .await
                    .is_err()
                {
                    OWNER.with_borrow_mut(|o| o.timers.remove(&(id, timer)));
                    let mut params = json!({"timer":timer});
                    if id == NETWORK {
                        params["isOnline"] = json!(link_online().await);
                    }
                    let _ = call(id, "timer", params).await;
                }
            });
        }
        Some("cancelTimer" | "forgetTimer") => {
            OWNER.with_borrow_mut(|o| o.timers.remove(&(id, timer)));
        }
        Some(
            "changed" | "setResuming" | "setCutOff" | "setScheduled" | "setAwaiting" | "abortRetry",
        ) => {
            let waiting = (item["k"] == "setAwaiting").then(|| {
                let tab = item["tab"].as_str().unwrap_or_default().to_owned();
                OWNER.with_borrow_mut(|o| {
                    let (last, coming) = o.awaiting.entry(tab.clone()).or_default();
                    *last = item["awaiting"] == true;
                    *coming += 1;
                });
                tab
            });
            hub::spawn(async move {
                if let Err(e) = update(item).await {
                    eprintln!("[resume] {}", e.message);
                }
                if let Some(tab) = waiting {
                    OWNER.with_borrow_mut(|o| {
                        if let Some((_, coming)) = o.awaiting.get_mut(&tab) {
                            *coming -= 1;
                            if *coming == 0 {
                                o.awaiting.remove(&tab);
                            }
                        }
                    });
                }
            });
        }
        _ => {}
    }
}

async fn update(item: Value) -> R<()> {
    let ctx = ctx_of(DESKTOP).ok_or_else(no_desktop)?;
    let tab = item["tab"].as_str().unwrap_or_default();
    match item["k"].as_str() {
        Some("changed") if item["online"] == true => {
            call(RESUME, "flush", json!({"env":env(&ctx,"").await?})).await?;
        }
        Some("setResuming") => ctx.set_resuming(tab, item["resuming"] == true).await?,
        Some("setCutOff") => {
            ctx.set_cut_off(tab, item["cutOff"].as_str().map(str::to_owned))
                .await?
        }
        Some("setScheduled") => {
            ctx.set_scheduled_retry(tab, item.get("retry").filter(|r| !r.is_null()).cloned())
                .await?
        }
        Some("setAwaiting") => {
            ctx.set_awaiting_connection(tab, item["awaiting"] == true)
                .await?
        }
        Some("abortRetry") => {
            desktop_control::command(
                &ctx,
                tab,
                json!({"type":"abort_retry"}),
                crate::sidecar::COMMAND_TIMEOUT,
            )
            .await?;
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn test_desktop() -> (tempfile::TempDir, Ctx) {
    test_desktop_with(hub::Local { ask, push })
}

#[cfg(test)]
fn test_desktop_with(resume: hub::Local) -> (tempfile::TempDir, Ctx) {
    use crate::pool::{self, Desktop, desktop_slot, state::Entry};

    let profile = tempfile::tempdir().unwrap();
    let owner = hub::Local {
        ask: pool::desktop_ask,
        push: pool::desktop_push,
    };
    hub::open_local(&pool::KIND, DESKTOP, &json!({}), owner).unwrap();
    let ctx = ctx_of(DESKTOP).unwrap();
    let mut entry = Entry::new(1, "held".into(), 6, "agent".into(), "ready".into());
    entry.cwd = Some("/work".into());
    let (frames, _) = tokio::sync::mpsc::unbounded_channel();
    ctx.with(|p| {
        p.desktop = Some(Desktop {
            lane_runtime: tokio::runtime::Handle::current(),
            slot: desktop_slot::Host::new(),
            events: crate::server::Events::new(&frames),
            inputs: Value::Null,
            profile: profile.path().to_owned(),
            published: vec![6],
            saving: true,
            bridge: Default::default(),
            next: Default::default(),
            paired: Default::default(),
            removing: Default::default(),
        });
        p.entries.push(entry);
    });
    open_with(profile.path().to_owned(), true, resume).unwrap();
    (profile, ctx)
}

/// The machine's calls to a tab's omp answered here, so no test starts a real one: a tab reads as its entry does, and
/// every command starts a turn.
#[cfg(test)]
fn without_omp(id: u64, q: &str, item: Value) -> hub::LocalFuture<R<Value>> {
    let answer = match q {
        "startTab" => ctx_of(DESKTOP).unwrap().with(|p| {
            let e = p.entry(item["tab"].as_str().unwrap()).unwrap();
            json!({"sidecar":e.seq,"status":e.status,"payloadStatus":e.status,"sessionHeld":false,
                "needsAccount":false,"rpc":true,"listening":e.status!="ready"})
        }),
        "command" => json!({"response":{"success":true,"data":{"turn":true}}}),
        _ => return ask(id, q, item),
    };
    Box::pin(async move { Ok(answer) })
}

#[cfg(test)]
pub(super) fn test_desktop_without_omp() -> (tempfile::TempDir, Ctx) {
    let (profile, ctx) = test_desktop_with(hub::Local {
        ask: without_omp,
        push,
    });
    // A tab opened in the test gets a real, unstarted lane, and a number of its own.
    ctx.with(|p| {
        p.entries[0].seq = p.next_seq();
        p.desktop.as_mut().unwrap().inputs = json!({"prefs":profile.path().join("prefs.json")});
    });
    (profile, ctx)
}

/// This computer's relaunch over `markers`, as the last process left them in the file.
#[cfg(test)]
pub(super) async fn test_relaunch(markers: &Value) -> Value {
    store(markers).unwrap();
    launch().await.unwrap();
    hub::run_here();
    test_markers()
}

#[cfg(test)]
pub(super) fn test_markers() -> Value {
    serde_json::from_slice(&std::fs::read(marker_file()).unwrap()).unwrap()
}

#[cfg(test)]
mod tests {
    use super::test_desktop as desktop;
    use super::*;
    #[tokio::test]
    async fn the_desktop_keeps_a_running_marker_through_quit_but_clears_a_stopped_turn() {
        let (profile, ctx) = desktop();
        launch().await.unwrap();
        ctx.with(|p| p.entries[0].tracking.run.running = true);
        ctx.on_running_change().await.unwrap();
        // Stock can supply the new file after agent_start.
        ctx.register_session_file("held", "/work/example.jsonl")
            .await
            .unwrap();
        let markers = || {
            serde_json::from_slice::<Value>(
                &std::fs::read(profile.path().join("interrupted-turns.json")).unwrap(),
            )
            .unwrap()
        };
        let running = markers();
        assert_eq!(running[0]["reason"], "running");
        assert_eq!(running[0]["sessionPath"], "/work/example.jsonl");
        assert_eq!(
            ask(RESUME, "launchRead", json!({})).await.unwrap()["markers"],
            running
        );

        ctx.with(|p| {
            p.desktop.as_mut().unwrap().saving = false;
            p.entries[0].tracking.run.running = false;
        });
        ctx.on_running_change().await.unwrap();
        assert_eq!(markers(), running);
        ctx.with(|p| {
            p.desktop.as_mut().unwrap().saving = true;
            p.entries[0].tracking.stopped = true;
        });
        ctx.on_running_change().await.unwrap();
        assert_eq!(markers(), json!([]));
    }

    mod managed {
        use super::*;
        use crate::agentctl::{
            journal::{bots::BotRecord, items::ItemRecord, system_clock},
            service::{self, AgentControl, Files},
        };
        use crate::pool::state::Entry;
        use crate::ports::Port;
        use crate::server::Events;
        use desktop_control::PORT;

        struct Registered;
        impl Drop for Registered {
            fn drop(&mut self) {
                if let Ok(c) = service::instance(PORT) {
                    c.host.port().close();
                }
                service::test_unregister(PORT);
            }
        }

        fn open_control(events: &Events, files: &Files) -> AgentControl {
            let state = serde_json::from_value(json!({"enabled":true, "tabs":[{
                "tabId":"held", "laneTab":"lane-582", "sessionPath":"worker-thread-582",
                "status":"ready", "title":"worker", "cwd":"/work"
            }]}))
            .unwrap();
            let port = Port::open(events, PORT, state).unwrap();
            AgentControl::new(
                port,
                Default::default(),
                files,
                Default::default(),
                system_clock(),
            )
            .unwrap()
        }

        fn seed(control: &AgentControl) {
            for (id, session) in [
                ("active", "worker-thread-582"),
                ("lost", "missing-thread-582"),
                ("down", "failed-thread-582"),
                ("denied", "denied-thread-582"),
                ("empty", "empty-thread-582"),
            ] {
                let tab = if id == "active" { "held" } else { id };
                let work = serde_json::from_value(json!({
                    "generation":7, "requestedBy":"home", "acceptedTab":tab, "session":session,
                    "effectKey":id, "revoked":id=="denied", "released":id=="denied"
                }))
                .unwrap();
                control
                    .items()
                    .add(ItemRecord {
                        id: id.into(),
                        bot: "bot".into(),
                        session: "home".into(),
                        status: "working".into(),
                        work: Some(work),
                        version: 1,
                        ..Default::default()
                    })
                    .unwrap();
            }
        }

        async fn shutdown(ctx: &Ctx, events: &Events, control: &AgentControl) {
            launch().await.unwrap();
            ctx.with(|p| {
                p.desktop.as_mut().unwrap().events = events.clone();
                let e = &mut p.entries[0];
                let native = interrupted_worker();
                e.backend = Some(serde_json::from_value(native["backend"].clone()).unwrap());
                let mut handle = native["resumeHandle"].clone();
                handle["nativeId"] = json!("worker-thread-582");
                e.resume_handle = Some(serde_json::from_value(handle).unwrap());
                e.opened_by_session = Some("home".into());
                e.tracking.run.running = true;
            });
            ctx.register_session_file("held", "worker-thread-582")
                .await
                .unwrap();
            let release = || {
                let mut activity = json!({
                    "type":"released", "tabId":"held", "session":{"path":"worker-thread-582"}
                });
                ctx.prepare_control_activity(&mut activity);
                activity
            };
            assert_eq!(release()["session"]["path"], "worker-thread-582");
            assert!(crate::pool::app_update_work().0 && enabled().unwrap());
            ctx.begin_quit(events);
            ctx.with(|p| p.entries[0].tracking.run.running = false);
            ctx.on_running_change().await.unwrap();
            assert!(marked_tabs().contains("held"));
            let activity: crate::agentctl::runtime::Activity =
                serde_json::from_value(release()).unwrap();
            assert!(
                control
                    .released("held", activity.session.as_ref())
                    .is_none()
            );
            assert!(control.fates().find("held").is_none());
        }

        async fn add_failed_workers(ctx: &Ctx, missing_path: PathBuf) {
            let mut markers =
                ask(RESUME, "launchRead", json!({})).await.unwrap()["markers"].clone();
            assert_eq!(markers[0]["reason"], "running");
            assert_eq!(markers[0]["resumeHandle"]["nativeId"], "worker-thread-582");
            let worker = |session: &str| {
                let mut marker = interrupted_worker();
                marker["sessionPath"] = json!(session);
                marker["resumeHandle"]["nativeId"] = json!(session);
                marker
            };
            let mut missing = worker("missing-thread-582");
            missing["workerBinding"] = json!({"worktree":{
                "path":missing_path, "name":"worker", "branch":"fix", "baseCwd":"/base"
            }});
            markers.as_array_mut().unwrap().extend([
                missing,
                worker("failed-thread-582"),
                worker("denied-thread-582"),
                worker("empty-thread-582"),
            ]);
            ctx.with(|p| {
                let mut failed = Entry::new(2, "down".into(), 6, "agent".into(), "error".into());
                failed.failure = Some(json!({"message":"backend executable missing"}));
                failed.cwd = Some("/work".into());
                p.entries.push(failed);
                for (seq, tab) in [(3, "denied"), (4, "empty")] {
                    let mut ready = Entry::new(seq, tab.into(), 6, "agent".into(), "ready".into());
                    ready.cwd = Some("/work".into());
                    p.entries.push(ready);
                }
            });
            for tab in ["denied", "empty"] {
                ctx.register_session_file(tab, &format!("{tab}-thread-582"))
                    .await
                    .unwrap();
            }
            ctx.register_session_file("down", "failed-thread-582")
                .await
                .unwrap();
            store(&markers).unwrap();
        }

        thread_local! {
            /// The pauses instance 61 set before a failed worker's next try, fired by the test.
            static PAUSES: RefCell<Vec<u64>> = RefCell::default();
        }

        fn paused(id: u64, item: Value) {
            if item["k"] == "schedule" {
                PAUSES.with_borrow_mut(|pauses| pauses.extend(item["timer"].as_u64()));
                return;
            }
            push(id, item);
        }

        // Use the real marker file, item database and native assignment gate.
        // Only the worker backend RPCs are simulated.
        fn backend(id: u64, q: &str, item: Value) -> hub::LocalFuture<R<Value>> {
            if q != "command" {
                return ask(id, q, item);
            }
            Box::pin(async move {
                if item["sidecar"] == 4 {
                    return Ok(
                        json!({"response":{"success":true,"data":{"turn":false,"retried":false}}}),
                    );
                }
                if item["sidecar"] == 3 {
                    return Ok(
                        json!({"response":{"success":false, "code":"assignment_revoked",
                            "error":"This worker assignment has been revoked."}}),
                    );
                }
                assert_eq!(item["sidecar"], 1);
                assert_eq!(item["command"]["type"], "restore_interrupted");
                let control = service::instance(PORT).unwrap();
                assert!(control.native_worker(&control.host.state().tabs[0]));
                assert!(!service::revoked_native_session(
                    "lane-582",
                    Some("worker-thread-582")
                ));
                ctx_of(DESKTOP)
                    .unwrap()
                    .with(|p| p.entries[0].tracking.run.running = true);
                Ok(json!({"response":{"success":true,"data":{"turn":true}}}))
            })
        }

        #[tokio::test]
        async fn update_quit_keeps_the_assignment_for_the_relaunch_and_reports_missing_workers() {
            let _guard = crate::ipc::TEST_LOCK.lock().await;
            let (profile, ctx) = desktop();
            let (events, _tx, _rx) = Events::capture();
            let files = Files {
                items: Some(profile.path().join("items.json")),
                ..Default::default()
            };
            let control = open_control(&events, &files);
            seed(&control);
            shutdown(&ctx, &events, &control).await;
            control.host.port().close();
            drop(control);

            let control = open_control(&events, &files);
            control.bots().add(BotRecord {
                id: "bot".into(),
                name: "Bot".into(),
                home: Some("home".into()),
                ..Default::default()
            });
            service::test_register(PORT, control.clone());

            let _cleanup = Registered;
            ctx.with(|pool| pool.quitting = false);
            add_failed_workers(&ctx, profile.path().join("missing")).await;

            let owner = hub::Local {
                push: paused,
                ask: backend,
            };
            hub::open_local(&RESUME_KIND, 61, &json!({}), owner).unwrap();
            call(61, "launch", json!({})).await.unwrap();
            assert!(ctx.with(|p| p.entries[0].tracking.run.running));
            // The worker whose omp failed is tried again after a pause, its omp started again first: its opener hears
            // nothing before that try, here the last (the tab has no lane to start), failed too. The item store's
            // guard is held only between the tries: the last one writes to it.
            assert!(control.items().get("down").unwrap().events.is_empty());
            let pauses = PAUSES.take();
            assert_eq!(pauses.len(), 1);
            for timer in pauses {
                call(61, "timer", json!({"timer": timer})).await.unwrap();
                crate::hub::run_here();
            }
            assert!(PAUSES.take().is_empty());
            let store = control.items();
            let work = store.get("active").unwrap().work.as_ref().unwrap();
            assert!(work.authorized());
            assert_eq!(work.generation, 7);
            assert!(store.get("active").unwrap().events.is_empty());
            assert!(store.get("denied").unwrap().work.as_ref().unwrap().revoked);
            for (id, reason) in [
                ("lost", "checkout"),
                ("down", "backend executable missing"),
                ("denied", "assignment has been revoked"),
                ("empty", "no interrupted turn"),
            ] {
                let item = store.get(id).unwrap();
                let mut events = item.events.iter().rev();
                if id == "denied" {
                    // Confirmed release moves the item to waiting after the blocked report.
                    assert_eq!(item.status, "waiting");
                    let status = events.next().unwrap();
                    assert_eq!(status.kind, "status");
                    assert_eq!(status.text.as_deref(), Some("waiting"));
                }
                let event = events.next().unwrap();
                assert_eq!(event.state.as_deref(), Some("blocked"));
                assert!(event.text.as_deref().unwrap().contains(reason), "{event:?}");
            }
            let pending = store.pending_mail().unwrap();
            assert_eq!(pending.len(), 4);
            assert!(
                pending
                    .iter()
                    .all(|(path, mail)| path == "home" && mail.kind.as_str() == "blocked")
            );
        }
    }

    #[tokio::test]
    async fn relaunch_waits_once_for_the_existing_tab_and_never_lends_it_to_an_unknown_device() {
        let (_profile, ctx) = desktop();
        let marker = json!({"window":6,"tab":"old","cwd":"/work","kind":"agent",
            "sessionPath":"/work/example.jsonl","reason":"running","startedAt":1.0});
        let mut peer = marker.clone();
        peer["peer"] = json!("another-computer");
        store(&json!([marker, peer])).unwrap();
        ctx.with(|p| p.entries[0].status = "starting".into());
        ctx.register_session_file("held", "/work/example.jsonl")
            .await
            .unwrap();
        launch().await.unwrap();
        launch().await.unwrap();
        assert_eq!(OWNER.with_borrow(|o| o.listeners.len()), 1);
        let saved =
            serde_json::from_slice::<Value>(&std::fs::read(marker_file()).unwrap()).unwrap();
        assert_eq!(saved[0]["tab"], "held");
        assert_eq!(saved.as_array().unwrap().len(), 1, "{saved}");
        ctx.with(|p| p.entries[0].status = "ready".into());
        status(&ctx, "held").await.unwrap();
        assert!(OWNER.with_borrow(|o| o.listeners.is_empty()));
    }

    fn interrupted_worker() -> Value {
        let backend = json!({"kind":"provider_cli","provider":"codex"});
        json!({"window":6,"tab":"old-worker","cwd":"/work","kind":"agent",
            "sessionPath":"worker-thread","reason":"running","startedAt":1.0,
            "backend":backend,"resumeHandle":{"backend":backend,"nativeId":"worker-thread",
                "metadata":{"worker":"1"}}})
    }

    #[tokio::test]
    async fn relaunch_recovers_the_worker_once_beside_a_damaged_marker() {
        let (_profile, ctx) = desktop();
        let worker = interrupted_worker();
        store(&json!([{"reason":"unknown"}, worker, worker])).unwrap();
        ctx.with(|p| {
            let entry = &mut p.entries[0];
            entry.backend = Some(serde_json::from_value(worker["backend"].clone()).unwrap());
            entry.resume_handle =
                Some(serde_json::from_value(worker["resumeHandle"].clone()).unwrap());
            entry.status = "starting".into();
        });
        ctx.register_session_file("held", "worker-thread")
            .await
            .unwrap();
        launch().await.unwrap();
        assert_eq!(OWNER.with_borrow(|o| o.listeners.len()), 1);
        let read = ask(RESUME, "launchRead", json!({})).await.unwrap();
        assert_eq!(read["markers"].as_array().unwrap().len(), 1);
        assert_eq!(read["markers"][0]["tab"], "held");
        assert_eq!(read["markers"][0]["resumeHandle"], worker["resumeHandle"]);
    }

    #[tokio::test]
    async fn a_missing_native_worker_never_resumes_in_a_blank_tab_in_its_folder() {
        let (_profile, ctx) = desktop();
        store(&json!([interrupted_worker()])).unwrap();
        ctx.with(|p| {
            // No window available for openTab. The only candidate is an unrelated blank tab.
            p.desktop.as_mut().unwrap().published.clear();
            p.entries[0].status = "starting".into();
        });
        launch().await.unwrap();
        assert!(OWNER.with_borrow(|o| o.listeners.is_empty()));
    }

    #[tokio::test]
    async fn duplicate_unwritten_markers_claim_just_one_compatible_tab() {
        use crate::pool::state::Entry;

        let (profile, ctx) = desktop();
        let marker = json!({"window":6,"tab":"old","cwd":"/work","kind":"agent",
            "sessionPath":profile.path().join("unwritten.jsonl"),"prompt":"first instruction",
            "reason":"running","startedAt":1.0});
        store(&json!([marker, marker])).unwrap();
        ctx.with(|p| {
            p.entries[0].backend =
                Some(serde_json::from_value(interrupted_worker()["backend"].clone()).unwrap());
            for seq in [2, 3] {
                let mut tab = Entry::new(
                    seq,
                    format!("blank-{seq}"),
                    6,
                    "agent".into(),
                    "starting".into(),
                );
                tab.cwd = Some("/work".into());
                tab.local_status = Some(json!({"status":"starting"}));
                p.entries.push(tab);
            }
        });
        launch().await.unwrap();
        assert_eq!(OWNER.with_borrow(|o| o.listeners.len()), 1);
        let read = ask(RESUME, "launchRead", json!({})).await.unwrap();
        assert_eq!(read["markers"].as_array().unwrap().len(), 1);
        assert_eq!(read["markers"][0]["tab"], "blank-2");
    }

    #[tokio::test]
    async fn a_worker_without_an_account_is_offered_at_once_and_kept_for_the_next_launch() {
        let (_profile, ctx) = desktop();
        store(&json!([interrupted_worker()])).unwrap();
        ctx.with(|p| {
            let entry = &mut p.entries[0];
            entry.status = "error".into();
            entry.failure = Some(json!({"code": "needs_account"}));
        });
        ctx.register_session_file("held", "worker-thread")
            .await
            .unwrap();
        launch().await.unwrap();
        crate::hub::run_here();
        // No try can start it: nothing waits for a `ready` or a pause, the turn is offered and its marker kept.
        assert!(OWNER.with_borrow(|o| {
            o.listeners.is_empty() && o.timers.keys().all(|(id, _)| *id != RESUME)
        }));
        assert_eq!(
            ctx.with(|p| p.entries[0].cut_off.clone()).as_deref(),
            Some("failed")
        );
        let read = ask(RESUME, "launchRead", json!({})).await.unwrap();
        assert_eq!(read["markers"].as_array().unwrap().len(), 1);
        assert_eq!(read["markers"][0]["tab"], "held");
    }

    #[tokio::test]
    async fn a_device_turn_is_marked_with_the_device_it_runs_for() {
        use crate::pool::peer;
        let (_profile, ctx) = desktop();
        launch().await.unwrap();
        ctx.with(|p| {
            p.entries[0].win_id = peer::HOST;
            p.entries[0].tracking.run.running = true;
        });
        ctx.register_session_file("held", "/work/example.jsonl")
            .await
            .unwrap();
        // A device that only views the tab does not own its turn.
        peer::test_view("held", "viewer", "r1", false);
        ctx.on_running_change().await.unwrap();
        assert_eq!(test_markers()[0]["reason"], "running");
        assert!(test_markers()[0]["peer"].is_null());
        peer::test_view("held", "laptop", "r1", true);
        ctx.on_running_change().await.unwrap();
        assert_eq!(test_markers()[0]["peer"], "laptop");
    }

    #[tokio::test]
    async fn a_continued_turn_that_ends_within_one_batch_takes_its_launch_marker_with_it() {
        let (_profile, ctx) = test_desktop_without_omp();
        ctx.register_session_file("held", "/work/example.jsonl")
            .await
            .unwrap();
        let kept = test_relaunch(
            &json!([{"window":6,"tab":"old","cwd":"/work","kind":"agent",
            "sessionPath":"/work/example.jsonl","reason":"network","startedAt":1.0}]),
        )
        .await;
        // The retry was answered and its turn has not been seen yet: the marker stays for a crash right here.
        assert_eq!(kept[0]["reason"], "network");
        assert_eq!(kept[0]["tab"], "held");
        let answer = json!({"role":"assistant","content":[],"stopReason":"stop"});
        let turn = json!([{"type":"agent_start"}, {"type":"message_end","message":answer},
            {"type":"agent_end","messages":[answer]}]);
        ctx.feed("held", "events", &turn, false).await.unwrap();
        hub::run_here();
        assert_eq!(test_markers(), json!([]));
    }

    /// `held` waits for the connection after a turn the network failed.
    async fn waiting_for_the_network() -> (tempfile::TempDir, Ctx) {
        let (profile, ctx) = test_desktop_without_omp();
        ctx.register_session_file("held", "/work/example.jsonl")
            .await
            .unwrap();
        launch().await.unwrap();
        let offline = json!({"online":false, "isOnline":false});
        call(NETWORK, "report", offline).await.unwrap();
        let failed = json!({"role":"assistant","content":[],"stopReason":"error",
            "errorMessage":"getaddrinfo ENOTFOUND api.example.com"});
        let turn = json!([{"type":"agent_start"}, {"type":"message_end","message":failed},
            {"type":"agent_end","messages":[failed]}]);
        ctx.feed("held", "events", &turn, false).await.unwrap();
        hub::run_here();
        assert_eq!(test_markers()[0]["reason"], "network");
        assert!(ctx.with(|p| p.entries[0].awaiting_connection));
        (profile, ctx)
    }

    #[tokio::test]
    async fn a_cancelled_network_wait_leaves_no_marker() {
        let (_profile, ctx) = waiting_for_the_network().await;
        peer_step(&ctx, "cancelWait", "held").await.unwrap();
        hub::run_here();
        assert!(!ctx.with(|p| p.entries[0].awaiting_connection));
        assert_eq!(test_markers(), json!([]));
        assert!(OWNER.with_borrow(|o| o.awaiting.is_empty()));
    }

    #[tokio::test]
    async fn a_short_turn_that_ends_a_network_wait_leaves_no_marker() {
        let (_profile, ctx) = waiting_for_the_network().await;
        let answer = json!({"role":"assistant","content":[],"stopReason":"stop"});
        let turn = json!([{"type":"agent_start"}, {"type":"message_end","message":answer},
            {"type":"agent_end","messages":[answer]}]);
        ctx.feed("held", "events", &turn, false).await.unwrap();
        hub::run_here();
        assert!(!ctx.with(|p| p.entries[0].awaiting_connection));
        assert_eq!(test_markers(), json!([]));
    }

    #[test]
    fn e2e_shortens_the_waits_and_an_unusable_value_keeps_them() {
        let default = [30_000.0, 120_000.0];
        assert_eq!(parse_waits(Some("200, 1500"), &default), [200.0, 1500.0]);
        for raw in [
            None,
            Some(""),
            Some("0"),
            Some("200,"),
            Some("-1"),
            Some("inf"),
            Some("soon"),
        ] {
            assert_eq!(parse_waits(raw, &default), default, "{raw:?}");
        }
    }

    #[tokio::test]
    async fn a_device_tabs_cancel_never_reads_as_a_wait_of_this_computer() {
        let (_profile, ctx) = desktop();
        for op in ["cancel", "continue", "dismiss"] {
            let item = json!({"tab":"held","op":op});
            let own = ask(RESUME, "hostWait", item.clone()).await.unwrap();
            assert_eq!(own["handled"], false);
            ctx.with(|p| p.entries[0].device = Some("studio".into()));
            let away = ask(RESUME, "hostWait", item).await.unwrap_err();
            assert_eq!(away.code, "remote_offline");
            ctx.with(|p| p.entries[0].device = None);
        }
    }

    #[tokio::test]
    async fn a_device_tabs_wait_and_cut_turn_are_answered_by_the_host() {
        use crate::remote::devices::{
            client::LinkState,
            tab::{LinkError, Out, Sink, TabLink, TabOptions},
        };
        use futures_util::future::BoxFuture;
        use std::sync::{Arc, Mutex};

        struct Host(Mutex<Vec<(String, Value)>>);
        impl TabLink for Host {
            fn device(&self) -> String {
                "studio".into()
            }
            fn state(&self) -> LinkState {
                LinkState::Online
            }
            fn request(
                &self,
                method: &str,
                params: Value,
                _: Option<u64>,
            ) -> BoxFuture<'static, Result<Value, LinkError>> {
                self.0.lock().unwrap().push((method.into(), params));
                let answer = match method {
                    "tab.open" => Ok(json!({"cwd":"/work","kind":"agent","attached":true})),
                    "tab.dismissCut" => Err(LinkError::new("remote_timeout", "No answer")),
                    _ => Ok(Value::Null),
                };
                Box::pin(async move { answer })
            }
        }
        struct Quiet;
        impl Sink for Quiet {
            fn emit(&self, _: Out) {}
        }
        let link = Arc::new(Host(Mutex::default()));
        let options = TabOptions {
            rtab: "r1".into(),
            cwd: "/work".into(),
            kind: "agent".into(),
            fresh: false,
            agent_opened: false,
            worker_route: None,
            backend: None,
            resume_handle: None,
            session_title: None,
            lists_ref: None,
            offline_message: Arc::new(String::new),
            unanswered_message: Arc::new(String::new),
            keep_on_host: Arc::new(|| false),
            max_command_timeout_ms: 1000,
            known_codes: Arc::default(),
            bytes: None,
            sign_in: None,
        };
        let host = RemoteTab::new(options, link.clone(), Arc::new(Quiet));
        for (op, method) in [
            ("cancel", "tab.cancelWait"),
            ("continue", "tab.continueCut"),
            ("dismiss", "tab.dismissCut"),
        ] {
            let told = tell_host(&host, op).await;
            let asked = link.0.lock().unwrap().last().cloned().unwrap();
            assert_eq!(asked, (method.to_owned(), json!({"rtab":"r1"})));
            // A host that did not take it is told to the person, never read as done.
            assert_eq!(told.is_err(), op == "dismiss");
        }
    }

    #[tokio::test]
    async fn disabled_resume_does_not_wake_an_interrupted_worker() {
        let (profile, ctx) = desktop();
        let prefs = profile.path().join("prefs.json");
        crate::prefs::set(&prefs.to_string_lossy(), "resumeInterrupted", json!(false)).unwrap();
        store(&json!([interrupted_worker()])).unwrap();
        ctx.with(|p| p.entries[0].status = "starting".into());
        ctx.register_session_file("held", "worker-thread")
            .await
            .unwrap();
        launch().await.unwrap();
        assert!(OWNER.with_borrow(|o| o.listeners.is_empty()));
        assert_eq!(
            ask(RESUME, "launchRead", json!({})).await.unwrap()["markers"],
            json!([])
        );
    }
}
