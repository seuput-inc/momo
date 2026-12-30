//! The native generation's service connection. The same handlers that a hosted launch
//! drives over stdio run directly here. Its events stay in the core: in particular a
//! secret or an unredacted conclusion must never be forwarded as a shell event.
pub(crate) mod bots;
mod sessions;
pub(crate) use page::uses_model;
pub(crate) use sessions::sessions_changed;
pub(crate) fn host_only(kind: &Value) -> bool {
    web::config()["hostOnly"]
        .as_array()
        .is_some_and(|list| list.contains(kind))
}
mod awake;
pub(crate) use awake::{
    ipc_get_state as ipc_keep_awake_state, ipc_set_manual_hold as ipc_keep_awake_hold,
    register as register_awake, work_running,
};
mod disk;
pub(crate) mod home_repo;
mod memory;
mod schedules;
pub(crate) use memory::memory_launch;
#[cfg(test)]
pub(crate) use schedules::mirrors;
pub(crate) use schedules::{mirror_typed, routine_activity, wake_done};
mod managed;
pub(crate) use managed::{check_peer_item, item_receipt, require_item_peer};
mod peer_services;
mod web;
pub(crate) use web::{WEB_LAYOUT, restore_devices, save_web_layout};
mod page;

use crate::ipc::{Handled, IpcContext};
use crate::pages::broadcast;
use crate::server::{Call, Events, Fault, PushCall, Registry, Scope};
use momo_base::relock::Relock;
use serde_json::{Value, json, value::to_raw_value};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use tokio::sync::mpsc;
use tokio::task::{JoinHandle, JoinSet};

type R<T> = Result<T, Fault>;
static HANDLERS: OnceLock<Registry> = OnceLock::new();
static ACTIVE: Mutex<Option<Desktop>> = Mutex::new(None);
static CHANGE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(crate) fn install(registry: &Registry) {
    HANDLERS.get_or_init(|| registry.clone());
}

struct Services {
    shell: Events,
    profile: PathBuf,
    opts: Value,
    events: Events,
    logs: Arc<Mutex<ServiceLogs>>,
    #[cfg(test)]
    before_write: OnceLock<Arc<dyn Fn() + Send + Sync>>,
    scope: Scope,
    devices: OnceLock<u64>,
    bots: bots::State,
    challenges: managed::Challenges,
    sessions: sessions::State,
    home: home_repo::State,
    memory: memory::State,
    web: web::Host,
    awake: awake::Awake,
    runs: schedules::Runs,
}

// The event stream has no backpressure. Retain just the reports that used to wait
// in separate blocking tasks. Never hold this lock during an append.
#[derive(Default)]
struct ServiceLogs {
    waiting: VecDeque<Value>,
    writer: Option<JoinHandle<()>>,
}

struct Desktop {
    services: Arc<Services>,
    _frames: mpsc::UnboundedSender<crate::wire::Frame>,
    pump: JoinHandle<()>,
}

fn active() -> Option<Arc<Services>> {
    ACTIVE
        .relock()
        .as_ref()
        .map(|d| d.services.clone())
        .filter(|s| !s.scope.cancelled())
}

pub(crate) fn push_desktop(method: &str, params: Value) {
    if let Some(svc) = active() {
        svc.push(method, params, None);
    }
}

pub(crate) async fn call_desktop(method: &str, params: Value) -> R<Value> {
    let services = active();
    if let Some(svc) = services {
        return svc.call(method, params).await;
    }
    Err(Fault::new(
        "desktop_closed",
        "Desktop services have stopped",
    ))
}

fn timing(name: &str) -> Option<u64> {
    std::env::var(name)
        .ok()?
        .parse::<u64>()
        .ok()
        .filter(|n| *n > 0 && *n <= i64::MAX as u64)
}

pub(crate) fn runtime_log(
    profile: &Path,
    opts: &Value,
) -> (PathBuf, crate::logs::runtime::Context) {
    let file = profile.join("logs/gui-runtime.jsonl");
    let context = crate::logs::runtime::Context {
        app_version: opts["appVersion"].as_str().unwrap_or_default().to_owned(),
        platform: opts["platform"].as_str().unwrap_or_default().to_owned(),
        pid: std::process::id().into(),
        window_id: None,
        cwd: None,
    };
    (file, context)
}

pub(super) fn open_disk(profile: &Path, opts: &Value) -> R<()> {
    disk::bind();
    let (file, context) = runtime_log(profile, opts);
    crate::disk::open_desktop(
        profile,
        opts["diskAutomatic"] == true,
        opts["isolated"] == true,
        move |report| crate::logs::runtime::append(&file, &report, &context),
    )
}

pub(crate) async fn start(shell: Events, profile: PathBuf, opts: Value) -> R<Value> {
    let _change = CHANGE.lock().await;
    if ACTIVE.relock().is_some() {
        return Err(Fault::new(
            "instance_open",
            "Desktop services already running",
        ));
    }
    crate::web::uploads::on_whole(crate::ipc::fs::video::arrived);
    let (frames, rx) = mpsc::unbounded_channel();
    let services = Services::new(shell, profile, opts, &frames);
    let pump = tokio::spawn(services.clone().listen(rx));
    *ACTIVE.relock() = Some(Desktop {
        services: services.clone(),
        _frames: frames,
        pump,
    });
    let opened = services.open().await;
    if opened.is_err() {
        let failed = ACTIVE.relock().take();
        if let Some(d) = failed {
            d.stop(log_deadline()).await;
        }
    }
    opened
}

// Drain and flush share a budget inside the owner's 5 s EOF kill and the
// shell's 8 s teardown wait. Leave time for the other stores to close.
pub(crate) fn log_deadline() -> tokio::time::Instant {
    tokio::time::Instant::now() + std::time::Duration::from_secs(2)
}

/// A different private client disconnecting must never stop the desktop.
pub(crate) async fn close(ending: &Events, deadline: tokio::time::Instant) {
    if ACTIVE.relock().is_none() {
        return;
    }
    let _change = CHANGE.lock().await;
    let closing = ACTIVE
        .relock()
        .take_if(|d| d.services.shell.same_output(ending));
    if let Some(d) = closing {
        d.stop(deadline).await;
    }
}

impl Desktop {
    async fn stop(self, deadline: tokio::time::Instant) {
        let svc = &self.services;
        svc.scope.cancel();
        crate::disk::full::WATCH.paired(None);
        svc.close_awake().await;
        let _ = svc.call("logs.close", json!({"watcher":1})).await;
        let _ = svc.call("sessions.close", json!({"index":"desktop"})).await;
        let (tx, rx) = tokio::sync::oneshot::channel();
        super::post(move || {
            crate::app_update::close_desktop();
            crate::tools::close_desktop();
            let _ = tx.send(());
        });
        crate::disk::close_desktop().await;
        if let Some(cli) = crate::agent::cli_manager::shared() {
            cli.stop_scheduler();
        }
        crate::mcp_hub::close_all(&svc.events).await;
        crate::stats::close_all(&svc.events).await;
        svc.runs.stop(svc).await;
        crate::schedules::close_all(&svc.events).await;

        crate::aimemory::service::close_all(&svc.events);
        for (method, service) in [
            ("care.close", "desktop-care"),
            ("upkeep.close", "desktop-upkeep"),
        ] {
            let _ = svc.call(method, json!({"service":service})).await;
        }
        if let Some(id) = svc.devices.get() {
            let _ = svc
                .call("remote.devices.dispose", json!({"devices":id}))
                .await;
        }
        svc.stop_web().await;
        let _ = rx.await;
        self.pump.abort();
        let _ = self.pump.await;
        // No queued hostOnline/ready event may recreate a disposed sync clock.
        let _ = svc.call("memsync.dispose", json!({"sync":1})).await;
        // The receiver can no longer submit work. Finish before logs::close_all
        // writes the last repeat counts for this connection.
        let writer = svc.logs.relock().writer.take();
        if let Some(mut writer) = writer
            && tokio::time::timeout_at(deadline, &mut writer)
                .await
                .is_err()
        {
            writer.abort();
            let waiting = std::mem::take(&mut svc.logs.relock().waiting);
            eprintln!(
                "momo-core: service log drain timed out ({} queued)",
                waiting.len()
            );
        }
    }
}

impl Services {
    fn new(
        shell: Events,
        profile: PathBuf,
        opts: Value,
        frames: &mpsc::UnboundedSender<crate::wire::Frame>,
    ) -> Arc<Self> {
        Arc::new(Self {
            shell,
            profile,
            opts,
            events: Events::new(frames),
            logs: Default::default(),
            #[cfg(test)]
            before_write: OnceLock::new(),
            scope: Scope::detached(),
            devices: OnceLock::new(),
            bots: Default::default(),
            challenges: Default::default(),
            sessions: Default::default(),
            home: Default::default(),
            memory: Default::default(),
            web: Default::default(),
            awake: Default::default(),
            runs: Default::default(),
        })
    }
    async fn call(&self, method: &str, params: Value) -> R<Value> {
        dispatch(method, params, self.events.clone()).await
    }
    fn push(&self, method: &str, params: Value, bin: Option<Vec<u8>>) {
        if let Some(handler) = HANDLERS.get().and_then(|r| r.push(method)) {
            handler(PushCall {
                params: to_raw_value(&params).expect("JSON"),
                bin,
                events: self.events.clone(),
            });
        }
    }
    async fn open(self: &Arc<Self>) -> R<Value> {
        crate::disk::full::WATCH.paired(Some(self.events.clone()));
        // Use the same feed for log:snapshot and live batches. A missing log
        // directory is normal before the first run and must not prevent boot.
        if let Ok(agent) = std::path::absolute(momo_base::fs::path::omp_agent_dir())
            && let Err(error) = self
                .call(
                    "logs.start",
                    json!({
                        "watcher":1, "root":agent.with_file_name("logs"), "nextSequence":0
                    }),
                )
                .await
        {
            eprintln!("momo-core: cannot start the log watcher: {}", error.message);
        }
        self.call(
            "sessions.watch",
            json!({"index":"desktop","root":momo_base::fs::path::omp_agent_dir().join("sessions"),
                "profile":self.profile,"wslProfile":self.profile}),
        )
        .await?;
        self.open_awake().await;
        let id = self.open_web().await?;
        self.open_home_repo(&id);
        self.open_sessions(&id);
        self.legacy_demand(self.call("routines.itemFeeds", json!({})).await?["legacy"] == true);
        self.open_memory(&id).await?;
        let schedules = self.open_schedules().await?;
        self.call(
            "cliTools.subscribe",
            json!({"userData":self.profile,"scheduled":self.opts["scheduled"]["cliTools"] == true}),
        )
        .await?;
        let registry = crate::accounts::registry_for_dir(&self.profile);
        registry.watch_desktop_catalogs(self.events.clone());
        if let Some(links) = self.links() {
            links.bind_roles(Arc::new(move |record, check| {
                let registry = registry.clone();
                Box::pin(async move {
                    tokio::task::spawn_blocking(move || registry.exchange_roles(record, || check()))
                        .await
                        .map_err(|_| Fault::cancelled())?
                        .map_err(|_| Fault::cancelled())
                })
            }));
        }
        let devices = self.devices.get().expect("opened devices");
        self.call("remote.devices.start", json!({"devices":devices}))
            .await?;
        crate::pool::connect_restored_tabs(*devices).await?;
        Ok(
            json!({"devices":devices,"memsync":crate::memsync::started(1,&self.events),"mobileWeb":crate::tailscale::mobile_state()?["enabled"],"schedules":schedules["schedules"].as_array().map(Vec::len)}),
        )
    }
    fn links(&self) -> Option<Arc<crate::remote::devices::Devices>> {
        crate::remote::devices::instance(*self.devices.get()?)
    }

    fn queue_log(&self, report: Value) {
        let mut logs = self.logs.relock();
        logs.waiting.push_back(report);
        if logs.writer.is_some() {
            return;
        }
        let queue = self.logs.clone();
        let (file, context) = runtime_log(&self.profile, &self.opts);
        #[cfg(test)]
        let before = self.before_write.get().cloned();
        logs.writer = Some(tokio::task::spawn_blocking(move || {
            loop {
                let report = {
                    let mut logs = queue.relock();
                    let Some(report) = logs.waiting.pop_front() else {
                        // Retire under the same lock as enqueue, so a new arrival
                        // either reaches this writer or starts its successor.
                        *logs = ServiceLogs::default();
                        return;
                    };
                    report
                };
                #[cfg(test)]
                if let Some(before) = &before {
                    before();
                }
                // A panic used to end just that report's task.
                let _ = std::panic::catch_unwind(|| {
                    crate::logs::runtime::append(&file, &report, &context)
                });
            }
        }));
    }

    async fn listen(self: Arc<Self>, mut receiver: mpsc::UnboundedReceiver<crate::wire::Frame>) {
        let mut pending = JoinSet::new();
        // Reading peer quotas can finish out of order. One reader coalesces link changes
        // and discards snapshots invalidated while the disk read was in flight.
        let (remote_changed, mut changes) = tokio::sync::watch::channel(());
        let services = self.clone();
        pending.spawn(async move {
            while changes.changed().await.is_ok() {
                if let Some(owner) = services.links()
                    && let Ok(state) = owner.settings_state().await
                    && matches!(changes.has_changed(), Ok(false))
                {
                    broadcast("remote:state", state);
                }
            }
        });
        let mut web_url = Value::Null;
        loop {
            let frame = tokio::select! {
                Some(_) = pending.join_next(), if !pending.is_empty() => continue,
                frame = receiver.recv() => match frame {
                    Some(frame) => frame,
                    None => return,
                }
            };
            let (head, bin) = frame.into_parts();
            let Ok(mut frame) = serde_json::from_slice::<Value>(&head) else {
                continue;
            };
            let data = frame["data"].take();
            let Some(name) = frame["event"].as_str() else {
                continue;
            };
            self.session_event(&mut pending, name, &data);
            if self.awake_event(name, &data, || {
                remote_changed.send_replace(());
            }) {
                continue;
            }
            match name {
                crate::disk::full::STATE => {
                    self.push(
                        "web.diskFullState",
                        json!({"host":1, "files":data["files"]}),
                        None,
                    );
                }
                "logs.lines"
                    if data["watcher"] == 1
                        && data["batch"]["lines"]
                            .as_array()
                            .is_some_and(|lines| !lines.is_empty()) =>
                {
                    log_lines(&data["batch"]);
                }
                "remote.tab.log"
                | "aimemory.service.log"
                | "upkeep.log"
                | "memsync.log"
                | "sessions.mutationLog"
                | "remote.client.log" => {
                    let Some(report) = desktop_log_report(name, data) else {
                        continue;
                    };
                    self.queue_log(report);
                }
                "remote.devices.peerLimitsSet" => self.bots.homes_changed.notify_waiters(),
                "routines.itemsLegacyDemand" => self.legacy_demand(data["active"] == true),
                "remote.client.notice" if data["kind"] == "itemCheck" => {
                    self.item_notice(&mut pending, &data)
                }
                "remote.client.notice" => self.bot_notice(&mut pending, &data),
                "remote.devices.peerRevoked"
                    if self.devices.get().is_some_and(|id| data["devices"] == *id) =>
                {
                    if let Some(peer) = data["device"].as_str() {
                        crate::pool::peer::revoked(peer.to_owned());
                    }
                }
                "remote.peer.closed" => {
                    if let Some(link) = data["link"].as_u64() {
                        self.challenges.disconnected(link);
                        crate::pool::peer::disconnected(link, data["revoked"] == true);
                    }
                }
                "updateFeed.downloadProgress" => crate::app_update::desktop_progress(data),
                "desktop.rolesChanged" | "desktop.accountsChanged" => {
                    if let Some(owner) = self.links() {
                        owner.roles_changed();
                        if name == "desktop.accountsChanged" {
                            owner.announce(
                                |_| true,
                                crate::remote::devices::notices::ACCOUNTS_EVENT,
                                Value::Null,
                            );
                        }
                    }
                }
                "cliTools.state" => broadcast("cli-tools:state", data),
                "schedules.state" => {
                    if let Some(owner) = self.links() {
                        owner.schedules_changed(data["state"].clone());
                    }
                    broadcast("schedules:state", data["state"].clone());
                }
                "mobileWeb.state" if data["state"]["url"] != web_url => {
                    web_url = data["state"]["url"].clone();
                    if let Some(owner) = self.links() {
                        owner.web_link_changed(web_url.clone());
                    }
                }
                "aimemory.service.state" => self.memory_state(&mut pending, data),
                "remote.devices.computers"
                    if self.devices.get().is_some_and(|id| data["devices"] == *id) =>
                {
                    broadcast("remote:tailnet", data["computers"].clone());
                }
                "remote.devices.state" | "remote.client.state" => {
                    self.devices_state(&mut pending);
                    self.bots_state(&mut pending);
                    remote_changed.send_replace(());
                }
                "web.call" => self.web_call(&mut pending, data, bin),
                "web.resync" => self.resync(&mut pending, data),
                "web.devices.revoked" => {
                    let svc = self.clone();
                    pending.spawn(async move {
                        svc.device_removed(data["deviceId"].as_str().unwrap_or_default())
                            .await;
                    });
                }
                name if name.starts_with("schedules.") => self.schedule(&mut pending, name, data),
                "remote.ask" | "mobileWeb.ask" | "web.ask" | "memsync.ask" => {
                    let svc = self.clone();
                    let method = name.replace(".ask", ".answer");
                    pending.spawn(async move {
                        let result = match method.as_str() {
                            "memsync.answer" => svc.redact(&data).await,
                            "mobileWeb.answer" => svc.mobile(&data).await,
                            "web.answer" => svc.hook(&data).await,
                            _ => svc.remote(&data).await,
                        };
                        let answer = match result {
                            Ok(result) => json!({"call":data["call"],"ok":true,"result":result}),
                            Err(fault) => json!({"call":data["call"],"ok":false,"result":null,"message":fault.message}),
                        };
                        let _ = svc.call(&method, answer).await;
                    });
                }
                _ => {}
            }
        }
    }
}

/// A service's own line for `gui-runtime.jsonl`, under the source the diagnostics group it by.
fn service_line(event: &str, data: &Value) -> Value {
    let (source, message) = match event {
        "remote.tab.log" => ("remote-tab", data["step"].clone()),
        "memsync.log" => ("memory-sync", data["message"].clone()),
        "upkeep.log" => (
            "ai-memory",
            json!(format!(
                "upkeep-{}",
                data["message"].as_str().unwrap_or_default()
            )),
        ),
        _ => ("ai-memory", data["message"].clone()),
    };
    json!({"source":source,"message":message,"details":data["details"]})
}

#[test]
fn memory_services_write_their_lines_to_the_runtime_log() {
    let data = json!({"service":"desktop","message":"failed","details":{"step":"setup"}});
    for (event, source, message) in [
        ("aimemory.service.log", "ai-memory", "failed"),
        ("upkeep.log", "ai-memory", "upkeep-failed"),
        ("memsync.log", "memory-sync", "failed"),
    ] {
        assert_eq!(
            service_line(event, &data),
            json!({"source":source,"message":message,"details":{"step":"setup"}})
        );
    }
    assert_eq!(
        service_line("remote.tab.log", &json!({"step":"open","details":{}})),
        json!({"source":"remote-tab","message":"open","details":{}})
    );
}

/// A batch of the live omp log lines (`log:line`) only to the windows whose Logs panel follows them
/// (`log:snapshot {follow}`), a paired device's while its window is there. Nobody follows: no window is woken for
/// lines nobody shows.
fn log_lines(batch: &Value) {
    let windows = crate::logs::followers(|win| win < 0 && !crate::web::router::names(win));
    if !windows.is_empty() {
        crate::pages::send(&windows, "log:line", batch);
    }
}

pub(crate) fn paired_origin(dir: &Path, peer: &str) -> Option<Value> {
    let svc = active().filter(|s| s.profile == dir)?;
    let name = svc.links()?.paired_name(peer)?;
    Some(json!({"deviceId":peer,"name":name}))
}

pub(crate) fn projects_changed(shell: &Events, state: &Value) {
    if let Some(owner) = active()
        .filter(|svc| svc.shell.same_output(shell))
        .and_then(|svc| svc.links())
    {
        owner.announce(
            |_| true,
            crate::remote::devices::notices::PROJECTS_EVENT,
            state.clone(),
        );
    }
    broadcast("sidebar-projects:state", json!({"state":state}));
    crate::pool::close_finished_tabs(None, state);
}

pub(crate) fn omp_update_changed(state: &Value) {
    if let Some(owner) = active().and_then(|svc| svc.links()) {
        owner.announce(
            |_| true,
            crate::remote::devices::notices::OMP_UPDATE_EVENT,
            state.clone(),
        );
    }
}

async fn dispatch(method: &str, params: Value, events: Events) -> R<Value> {
    dispatch_bin(method, params, None, events).await
}

pub(crate) async fn dispatch_bin(
    method: &str,
    params: Value,
    bin: Option<Vec<u8>>,
    events: Events,
) -> R<Value> {
    let handler = HANDLERS
        .get()
        .and_then(|r| r.get(method))
        .ok_or_else(|| Fault::new("no_handler", method))?;
    let reply = handler(Call {
        params: to_raw_value(&params).map_err(Fault::internal)?,
        bin,
        events,
        scope: Scope::detached(),
    })
    .await?;
    serde_json::from_str(reply.result.get()).map_err(Fault::internal)
}

pub(crate) fn owns_peer(events: &Events, profile: &Path) -> bool {
    ACTIVE.relock().as_ref().is_some_and(|d| {
        d.services.profile == profile
            && d.services.events.same_output(events)
            && !d.services.scope.cancelled()
    })
}

fn desktop_log_report(name: &str, mut data: Value) -> Option<Value> {
    match name {
        "remote.client.log" => remote_link_report(&data),
        "sessions.mutationLog" => {
            // The session field is a basename, but an I/O error can repeat
            // the entire path. Keep the outcome and ordinary refusal codes.
            if data["details"]["reason"]
                .as_str()
                .is_some_and(|s| s.contains(['/', '\\']))
            {
                data["details"]["reason"] = json!("Path omitted");
            }
            Some(data)
        }
        _ => Some(service_line(name, &data)),
    }
}

/// A client number correlates transitions within this run without copying
/// device names, addresses or arbitrary strings supplied by a peer.
fn remote_link_report(data: &Value) -> Option<Value> {
    let event = data["event"].as_str()?;
    let input = &data["details"];
    let mut details = json!({"client":data["client"].as_u64()?});
    let fields: &[&str] = match event {
        "attempt" => &["n", "delayMs", "trigger", "refused"],
        "up" => &["outageMs", "attempts"],
        "down" => &["reason", "wasOnlineMs"],
        "gate-probe" => &["answer", "nextMs"],
        "deleted-read-failed" => &["code"],
        _ => return None,
    };
    for &field in fields {
        let Some(value) = input.get(field) else {
            continue;
        };
        let allowed = match field {
            "refused" => value.is_boolean(),
            "trigger" => matches!(
                value.as_str(),
                Some(
                    "start"
                        | "connect"
                        | "backoff"
                        | "gate"
                        | "tailnet"
                        | "peer"
                        | "focus"
                        | "resume"
                        | "online"
                )
            ),
            "reason" | "answer" | "code" => matches!(
                value.as_str(),
                Some(
                    "closed"
                        | "dead"
                        | "protocol"
                        | "local"
                        | "unreachable"
                        | "key_mismatch"
                        | "not_allowed"
                        | "blocked"
                        | "another_device"
                        | "timeout"
                        | "remote_timeout"
                        | "remote_blocked"
                )
            ),
            _ => value.is_u64(),
        };
        if allowed {
            details[field] = value.clone();
        }
    }
    Some(json!({"source":"remote-link","message":event,"details":details}))
}

#[cfg(test)]
mod service_logs;

#[cfg(test)]
mod log_tests {
    use super::*;
    use crate::ipc::Caller;
    use momo_base::wire::Frame;
    use tokio::sync::mpsc::UnboundedReceiver;

    #[test]
    fn a_delete_failure_never_logs_a_path_from_the_error() {
        for path in ["/private/test.jsonl", r"C:\private\test.jsonl"] {
            let mut report = json!({"source":"session-delete","message":"failed",
                "details":{"session":"test.jsonl","device":"local","reason":format!("Failed to delete {path}")}});
            let safe = desktop_log_report("sessions.mutationLog", report.clone()).unwrap();
            report["details"]["reason"] = json!("Path omitted");
            assert_eq!(safe, report);
        }
    }

    #[test]
    fn remote_link_reports_keep_only_transition_facts() {
        for (event, input, expected) in [
            (
                "attempt",
                json!({"n":1,"delayMs":0,"trigger":"peer","refused":false}),
                json!({"client":7,"n":1,"delayMs":0,"trigger":"peer","refused":false}),
            ),
            (
                "up",
                json!({"outageMs":80,"attempts":2,"appVersion":"/private"}),
                json!({"client":7,"outageMs":80,"attempts":2}),
            ),
            (
                "down",
                json!({"reason":"dead","wasOnlineMs":10,"name":"private","deviceId":"private","path":"/private"}),
                json!({"client":7,"reason":"dead","wasOnlineMs":10}),
            ),
            (
                "gate-probe",
                json!({"answer":"blocked","nextMs":400}),
                json!({"client":7,"answer":"blocked","nextMs":400}),
            ),
            (
                "deleted-read-failed",
                json!({"code":"private"}),
                json!({"client":7}),
            ),
            (
                "down",
                json!({"reason":"/private","wasOnlineMs":"private"}),
                json!({"client":7}),
            ),
        ] {
            assert_eq!(
                desktop_log_report(
                    "remote.client.log",
                    json!({"client":7,"event":event,"details":input})
                ),
                Some(json!({"source":"remote-link","message":event,"details":expected}))
            );
        }
        assert!(remote_link_report(&json!({"client":7,"event":"private"})).is_none());
    }

    fn window(win: i64) -> IpcContext {
        IpcContext {
            caller: Caller {
                key: format!("w{win}"),
                window: Some(win),
                conn_id: None,
                device_id: None,
                schedule_reservation_id: None,
                native_window: None,
            },
            user_data: None,
        }
    }

    async fn follow(win: i64, follow: bool) {
        crate::logs::ipc_snapshot(window(win), vec![json!({ "follow": follow })])
            .await
            .unwrap();
    }

    /// Each window's `log:line` pushes so far.
    fn pushed(frames: &mut UnboundedReceiver<Frame>) -> Vec<(i64, Value)> {
        let mut got = Vec::new();
        while let Ok(frame) = frames.try_recv() {
            let (head, bin) = frame.parts();
            let head: Value = serde_json::from_slice(head).unwrap();
            if head["event"] == "page.push" && head["data"]["ch"] == "log:line" {
                let data = serde_json::from_slice(bin.unwrap()).unwrap();
                got.push((head["data"]["win"].as_i64().unwrap(), data));
            }
        }
        got
    }

    /// No Logs panel follows: a batch wakes no window. One follows: only its window hears it, never as a broadcast to
    /// every window. It stops following, or its window closes: no window again. A paired device's window that is gone
    /// is forgotten.
    #[tokio::test]
    async fn log_lines_reach_only_the_windows_that_follow_them() {
        let _lock = crate::ipc::TEST_LOCK.lock().await;
        let (owner, _keep_owner, mut pages) = Events::capture();
        crate::pages::attach(owner);
        let (shell, _keep_shell, mut broadcasts) = Events::capture();
        momo_base::ipc::pages::attach(shell);
        let batch = json!({ "lines": ["omp ready"], "nextSequence": 1 });

        log_lines(&batch);
        assert!(pushed(&mut pages).is_empty());

        follow(2, true).await;
        log_lines(&batch);
        assert_eq!(pushed(&mut pages), [(2, batch.clone())]);

        follow(2, false).await;
        log_lines(&batch);
        assert!(pushed(&mut pages).is_empty());

        follow(3, true).await;
        follow(4, true).await;
        log_lines(&batch);
        assert_eq!(pushed(&mut pages), [(3, batch.clone()), (4, batch.clone())]);
        crate::logs::window_closed(3);
        crate::logs::window_closed(4);
        log_lines(&batch);
        assert!(pushed(&mut pages).is_empty());

        // A paired device's window the router no longer names.
        let mut phone = window(-40);
        phone.caller.conn_id = Some("conn-40".into());
        phone.caller.native_window = Some(false);
        crate::logs::ipc_snapshot(phone, vec![json!({ "follow": true })])
            .await
            .unwrap();
        log_lines(&batch);
        assert!(pushed(&mut pages).is_empty());
        assert!(crate::logs::followers(|_| false).is_empty());
        // Other tests may broadcast meanwhile: only a log:line broadcast counts.
        while let Ok(frame) = broadcasts.try_recv() {
            let head: Value = serde_json::from_slice(frame.parts().0).unwrap();
            assert_ne!(
                head["data"]["channel"], "log:line",
                "log:line was broadcast"
            );
        }
    }
}

#[cfg(test)]
mod peer_tests {
    use super::*;
    use crate::pool::peer;
    use crate::remote::devices::routes::Loopback;

    async fn check_paired_images(wire: &mut Loopback, root: &Path, home: &Path) -> Value {
        let folder = root.join("Application Support");
        std::fs::create_dir(&folder).unwrap();
        let file = folder.join("preview.png");
        std::fs::write(&file, b"\x89PNG\r\n\x1a\n").unwrap();
        let mut request =
            json!({"rtab":"r1","cwd":"/ignored","path":"Application Support/preview.png"});
        let first = wire.request("fs.readImage", request.clone()).await;
        let image = &first["result"];
        assert_eq!(
            image["dataUrl"], "data:image/png;base64,iVBORw0KGgo=",
            "{first}"
        );
        request["path"] = json!(file);
        request["known"] = json!({"size":image["size"],"mtimeMs":image["mtimeMs"]});
        let cached = wire.request("fs.readImage", request.clone()).await;
        assert_eq!(cached["result"]["unchanged"], true, "{cached}");
        assert!(cached["result"]["dataUrl"].is_null());

        std::fs::write(&file, b"not an image").unwrap();
        let bad = wire.request("fs.readImage", request.clone()).await;
        assert_eq!(bad["result"]["code"], "unsupported_image", "{bad}");
        request["rtab"] = json!("not-open");
        assert_eq!(
            wire.request("fs.readImage", request).await["error"]["code"],
            "unknown_tab"
        );

        // Absolute references in a bot reply belong to the host, even outside the bot's cwd.
        let workspace = home.join("momo/workspaces/app/task/화면.png");
        for file in [
            home.join("projects/app/chart.png"),
            home.join("Library/Application Support/momo/artifacts/preview.png"),
            workspace.clone(),
        ] {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, b"\x89PNG\r\n\x1a\n").unwrap();
            let shot = json!({"rtab":"r1","path":file});
            let read = wire.request("fs.readImage", shot).await;
            assert_eq!(
                read["result"]["dataUrl"], "data:image/png;base64,iVBORw0KGgo=",
                "{read}"
            );
        }
        json!({"rtab":"r1","path":workspace})
    }

    async fn check_tab_refusals(wire: &mut Loopback, bot: &Path) {
        let duplicate = wire
            .request(
                "tab.open",
                json!({"rtab":"r3","sessionPath":"/test/held.jsonl"}),
            )
            .await;
        assert_eq!(duplicate["error"]["code"], "session_open_in_tab");
        assert_eq!(
            duplicate["error"]["holder"],
            json!({"device":wire.peer,"rtab":"r1","name":""})
        );
        let removing = bot.join("removing");
        std::fs::create_dir_all(removing.join("src")).unwrap();
        // Removal claims omit Windows' \\?\ prefix. Git can send the child with forward slashes.
        let root = momo_base::fs::disk::real(&removing).await.unwrap();
        let child = root.join("src").to_string_lossy().replace('\\', "/");
        peer::test_removing(root).await;
        for cwd in [json!(removing), json!(child)] {
            let refused = wire
                .request("tab.open", json!({"rtab":"r4","cwd":cwd,"fresh":true}))
                .await;
            assert_eq!(refused["error"]["code"], "worktree_removing", "{refused}");
            assert!(refused["error"].get("holder").is_none());
        }
        // An open refused on its way to the worktree (here no stock storage reads the header) leaves no tab, but the
        // session stays asked for: the device tries again.
        let worker = bot.join("worker.jsonl").to_string_lossy().into_owned();
        std::fs::write(&worker, "").unwrap();
        let refused = wire
            .request(
                "tab.open",
                json!({"rtab":"r4","cwd":removing,"sessionPath":worker}),
            )
            .await;
        assert_eq!(
            refused["error"]["code"], "sessions_unavailable",
            "{refused}"
        );
        assert!(crate::sessions::deleted::asked(&worker));
        // `formal/worker-reopen` F6: another view of it that comes back by itself takes nobody's mark away.
        peer::test_view_ended(&wire.peer, "r6").await;
        let ended = wire
            .request("tab.open", json!({"rtab":"r6","sessionPath":worker}))
            .await;
        assert_eq!(ended["error"]["code"], "view_ended", "{ended}");
        assert!(crate::sessions::deleted::asked(&worker));
        let deleted = bot.join("deleted.jsonl").to_string_lossy().into_owned();
        crate::sessions::deleted::add_of(&deleted, None, None);
        let gone = wire
            .request("tab.open", json!({"rtab":"r5","sessionPath":deleted}))
            .await;
        crate::sessions::deleted::clear(&deleted);
        assert_eq!(gone["error"]["code"], "session_deleted");
        for rtab in ["r3", "r4", "r5"] {
            let start = wire.request("tab.start", json!({"rtab":rtab})).await;
            assert_eq!(start["error"]["code"], "unknown_tab");
        }
    }

    use managed::tests::Case;
    macro_rules! managed_case {
        ($name:ident, $case:ident) => {
            #[tokio::test]
            async fn $name() {
                isolated_managed_peer(
                    concat!("hub::desktop::peer_tests::", stringify!($name)),
                    Case::$case,
                )
                .await;
            }
        };
    }
    managed_case!(managed_peer_only_accepts_a_fenced_generation, Normal);
    managed_case!(
        managed_peer_blocks_deleted_session_before_snapshot_refresh,
        Deleted
    );
    managed_case!(
        managed_peer_reconnects_before_bind_to_its_own_session,
        Reconnect
    );
    managed_case!(managed_peer_retries_after_expiry_before_submission, Expire);
    managed_case!(
        managed_peer_never_repeats_a_turn_with_a_lost_reply,
        LostReply
    );
    managed_case!(managed_peer_submits_a_first_goal_once, Goal);
    managed_case!(
        managed_peer_rejects_deletion_before_bind_even_after_close,
        BeforeBind
    );
    managed_case!(
        managed_peer_rolls_back_after_reconnecting_and_expiring,
        Rollback
    );

    fn isolated_peer_home(test: &str) -> Option<tempfile::TempDir> {
        // Instance zero lives for the lifetime of the hub. Give this paired
        // desktop its own process, profile and home, including on failure.
        const CHILD: &str = "MOMO_TEST_MANAGED_PEER";
        let home = tempfile::tempdir().unwrap();
        if std::env::var_os(CHILD).is_none() {
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", test])
                .env(CHILD, "1")
                .env("MOMO_TEST_MOMO_HOME", home.path())
                .output()
                .unwrap();
            let out = String::from_utf8_lossy(&child.stdout);
            assert!(
                child.status.success() && out.contains("1 passed"),
                "{out}\n{}",
                String::from_utf8_lossy(&child.stderr)
            );
            return None;
        }
        Some(home)
    }

    async fn isolated_managed_peer(test: &str, case: Case) {
        let Some(home) = isolated_peer_home(test) else {
            return;
        };
        let _lock = crate::ipc::TEST_LOCK.lock().await;
        crate::server::registry();
        let profile = home.path();
        let (events, frames, rx) = Events::capture();
        let mut wire = Loopback::open(profile, events.clone(), web::peer_request).await;
        let _fixture = sessions::Fixture::new(profile, events.clone(), frames, rx, wire.id);
        let denied = wire.request("host.item.fence", json!({})).await;
        assert_eq!(denied["error"]["code"], "remote_blocked", "{denied}");
        Box::pin(managed::tests::check(&mut wire, profile, events, case)).await;
    }

    /// The phone's tabs are open on this computer from its launch, not from the phone's next visit: an agent can close
    /// one meanwhile, and an interrupted turn goes on in its own tab. A device whose cookie has expired gets none: its
    /// tabs would start their agents for nobody.
    #[tokio::test]
    async fn a_paired_pages_tabs_come_back_at_launch_without_the_page() {
        const CHILD: &str = "MOMO_TEST_RESTORED_PAGE";
        let home = tempfile::tempdir().unwrap();
        if std::env::var_os(CHILD).is_none() {
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "hub::desktop::peer_tests::a_paired_pages_tabs_come_back_at_launch_without_the_page",
                ])
                .env(CHILD, "1")
                .env("MOMO_TEST_MOMO_HOME", home.path())
                .output()
                .unwrap();
            let out = String::from_utf8_lossy(&child.stdout);
            assert!(
                child.status.success() && out.contains("1 passed"),
                "{out}\n{}",
                String::from_utf8_lossy(&child.stderr)
            );
            return;
        }
        let _lock = crate::ipc::TEST_LOCK.lock().await;
        crate::server::registry();
        let profile = home.path();
        let now = momo_base::clock::now_ms();
        let device = |id: &str, paired_days: u64, seen_days: u64| {
            let ago = |days: u64| now - days * 24 * 60 * 60 * 1000;
            json!({"deviceId":id,"name":"n","userAgent":"u","tailscaleLogin":null,"nodeId":null,
                "secretSha256":crate::sha256_hex(b"secret"),"publicKeyJwk":null,"grants":["workspace"],"uiPrefs":{},
                "createdAt":ago(paired_days),"lastSeenAt":ago(seen_days)})
        };
        std::fs::write(
            profile.join("web-devices.json"),
            json!({"v":2,"devices":[
                device("away", 40, 15), device("old", 91, 0), device("phone", 40, 13)]})
            .to_string(),
        )
        .unwrap();
        let layout = |title: &str| {
            json!({"version":1,"activeIndex":0,"cwd":profile,
                "tabs":[{"cwd":profile,"kind":"agent","title":title}]})
        };
        crate::prefs::set(
            &profile.join("prefs.json").to_string_lossy(),
            "webTabLayouts",
            json!({"away":layout("Not seen for 15 days"),"old":layout("Paired 91 days ago"),
                "phone":layout("Child waits"),"removed":layout("Not paired")}),
        )
        .unwrap();
        let (events, frames, rx) = Events::capture();
        let wire = Loopback::open(profile, events.clone(), web::peer_request).await;
        let _fixture = sessions::Fixture::new(profile, events.clone(), frames, rx, wire.id);
        let _seen = peer::test_owner(events, profile.to_owned()).await;
        // What reads a saved layout back (`hub::open_desktop`).
        super::super::install();
        let (send, opened) = tokio::sync::oneshot::channel();
        super::super::post(move || {
            let owner = super::super::Local {
                ask: |_, _, _| Box::pin(async { Ok(Value::Null) }),
                push: |_, _| {},
            };
            let _ = send.send(super::super::open_local(
                &crate::pool::layout::KIND,
                WEB_LAYOUT,
                &json!({}),
                owner,
            ));
        });
        opened.await.unwrap().unwrap();
        restore_devices().await;
        let tabs = |win| crate::pool::ipc_tabs_for_window(Some(crate::pool::DESKTOP), win);
        let phone = tabs(-1).await.unwrap();
        assert_eq!(phone.as_array().unwrap().len(), 1, "{phone}");
        assert_eq!(phone[0]["title"], "Child waits");
        assert_eq!(tabs(-2).await.unwrap(), json!([]));
        assert_eq!(
            crate::web::router::window_of(-1),
            Some((1, "phone".to_owned()))
        );
        // The page's own visit finds that window, not a second copy of its tabs.
        restore_devices().await;
        assert_eq!(tabs(-1).await.unwrap().as_array().unwrap().len(), 1);
        assert_eq!(tabs(-2).await.unwrap(), json!([]));
    }

    #[tokio::test]
    async fn a_paired_computer_makes_merges_and_removes_worktrees_here() {
        // Worktrees go under Momo's home: this test has its own.
        const CHILD: &str = "MOMO_TEST_PAIRED_WORKTREE";
        let home = tempfile::tempdir().unwrap();
        if std::env::var_os(CHILD).is_none() {
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "hub::desktop::peer_tests::a_paired_computer_makes_merges_and_removes_worktrees_here",
                ])
                .env(CHILD, "1")
                .env("MOMO_TEST_MOMO_HOME", home.path())
                .output()
                .unwrap();
            let out = String::from_utf8_lossy(&child.stdout);
            assert!(
                child.status.success() && out.contains("1 passed"),
                "{out}\n{}",
                String::from_utf8_lossy(&child.stderr)
            );
            return;
        }
        let _lock = crate::ipc::TEST_LOCK.lock().await;
        crate::server::registry();
        let profile = home.path().join("profile");
        std::fs::create_dir_all(&profile).unwrap();
        let (events, frames, rx) = Events::capture();
        let mut wire = Loopback::open(&profile, events.clone(), web::peer_request).await;
        let _fixture = sessions::Fixture::new(&profile, events.clone(), frames, rx, wire.id);
        let _seen = peer::test_owner(events.clone(), profile.clone()).await;
        for (method, params) in [
            (
                "prefs.bind",
                json!({"prefsFile":profile.join("prefs.json"),"locale":"en"}),
            ),
            // No omp account is signed in, so the index lists no saved session.
            (
                "sessions.configure",
                json!({"index":"desktop","bots":{"root":home.path().join("bots"),"file":profile.join("bots.json")}}),
            ),
        ] {
            crate::server::registry().get(method).unwrap()(Call {
                params: to_raw_value(&params).unwrap(),
                scope: Scope::detached(),
                bin: None,
                events: events.clone(),
            })
            .await
            .unwrap();
        }
        let control = managed::tests::control(&profile, &momo_base::paths::momo_home(), &events);
        Box::pin(peer_services::tests::worktrees(
            &mut wire,
            home.path(),
            &control.agent,
        ))
        .await;
    }

    async fn control_list(profile: &Path) {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let path = &crate::control::spawn_env(String::new())["MOMO_SOCKET"];
        #[cfg(unix)]
        let stream = tokio::net::UnixStream::connect(path).await.unwrap();
        #[cfg(windows)]
        let stream = tokio::net::windows::named_pipe::ClientOptions::new()
            .open(path)
            .unwrap();
        let mut client = BufReader::new(stream);
        let token = std::fs::read_to_string(profile.join("control/token")).unwrap();
        for request in [
            json!({"id":1,"method":"hello","protocol":1,"token":token.trim()}),
            json!({"id":2,"method":"tool","tool":"momo_bot","args":{"action":"list"}}),
        ] {
            client
                .write_all(format!("{request}\n").as_bytes())
                .await
                .unwrap();
            let mut line = String::new();
            client.read_line(&mut line).await.unwrap();
            let reply: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(reply["id"], request["id"]);
            assert_eq!(reply["ok"], true, "{reply}");
            if reply["id"] == 2 {
                assert_eq!(reply["result"]["isError"], false, "{reply}");
                assert!(reply["result"]["text"].as_str().unwrap().contains("Ada"));
            }
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn paired_heartbeat_reconnect_and_local_control_progress_during_worker_turns() {
        use crate::agentctl::journal::bots::BotRecord;
        use crate::agentctl::service::work::items_feed::PEER_QUERY;
        use crate::stats::bot::{Event, Ledger, Owner};
        let Some(home) = isolated_peer_home(std::thread::current().name().unwrap()) else {
            return;
        };
        let profile = home.path();
        let _lock = crate::ipc::TEST_LOCK.lock().await;
        let (events, frames, rx) = Events::capture();
        crate::server::registry().get("prefs.bind").unwrap()(Call {
            params: to_raw_value(&json!({"prefsFile":profile.join("prefs.json"),"locale":"en"}))
                .unwrap(),
            scope: Scope::detached(),
            bin: None,
            events: events.clone(),
        })
        .await
        .unwrap();
        let mut wire = Loopback::open(profile, events.clone(), web::peer_request).await;
        let _fixture = sessions::Fixture::new(profile, events.clone(), frames, rx, wire.id);
        let _seen = peer::test_owner(events.clone(), profile.into()).await;
        let control = managed::tests::control(profile, profile, &events);
        control.agent.bots().add(BotRecord {
            id: "ada".into(),
            name: "Ada".into(),
            home: Some("home".into()),
            folder: profile.to_string_lossy().into_owned(),
            ..Default::default()
        });
        // A relative socket fits even a deep macOS runner scratch folder. Only this child changes cwd.
        let previous = std::env::current_dir().unwrap();
        std::env::set_current_dir(profile).unwrap();
        crate::control::desktop::start(&events, Path::new("."), &tokio::runtime::Handle::current())
            .await;
        let (tx, rx) = tokio::sync::oneshot::channel();
        let folder = profile.to_owned();
        crate::hub::post(move || {
            let _ = tx.send(Ledger::open(folder));
        });
        let ledger = rx.await.unwrap();
        let owner = |id: &str| Owner {
            tab: id.into(),
            session: id.into(),
            bot: None,
            parents: vec![],
            parent_bot: (id != "home").then(|| "ada".into()),
        };
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            // Complete one round of both transports while both turns are
            // active, then replace the connection as the turns finish.
            for running in [true, false] {
                let turns = async {
                    for id in ["first", "second"] {
                        control.agent.note_step(id, running);
                        if running {
                            ledger.record(owner(id), Event::Start);
                            let bill = Event::message(
                                &json!({"role":"assistant","usage":{"input":7,"output":3}}),
                            )
                            .unwrap();
                            ledger.record(owner(id), bill);
                        } else {
                            ledger.record(owner(id), Event::End);
                        }
                    }
                    control.agent.observe_bots();
                    control.agent.schedule_rooms_settle();
                    let usage = ledger.read(owner("home")).await.unwrap();
                    let tokens: u64 = ["today", "yesterday"]
                        .iter()
                        .map(|day| usage[day]["workerTokens"].as_u64().unwrap())
                        .sum();
                    assert_eq!(tokens, 20, "{usage}");
                };
                let remote = async {
                    if !running {
                        wire.reconnect().await;
                    }
                    wire.heartbeat().await;
                    let result = wire
                        .request(PEER_QUERY, json!({"protocol":2,"action":"itemsFeed"}))
                        .await;
                    assert_eq!(result["result"]["kind"], "seed", "{result}");
                    let applied = control.agent.bots_remote(&json!({
                        "device":"loopback", "online":true, "feed":result["result"]
                    }));
                    assert_eq!(applied["applied"], true);
                };
                tokio::join!(turns, remote, control_list(profile));
            }
            // A read is ordered after the previous record's atomic save.
            let saved: Value =
                serde_json::from_slice(&std::fs::read(profile.join("bot-usage.json")).unwrap())
                    .unwrap();
            for id in ["first", "second"] {
                let worker = &saved["bots"]["ada"][id];
                assert_eq!(worker["worker"], true);
                let tokens: u64 = worker["live"]
                    .as_object()
                    .unwrap()
                    .values()
                    .map(|day| day["tokens"].as_u64().unwrap())
                    .sum();
                assert_eq!(tokens, 10);
            }
        })
        .await
        .expect("worker turns stalled the desktop");
        crate::control::close_all(&events).await;
        peer::test_close().await;
        std::env::set_current_dir(previous).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn paired_codex_effort_reaches_turn_start() {
        use std::os::unix::fs::PermissionsExt;
        const CHILD: &str = "MOMO_TEST_PAIRED_CODEX";
        if std::env::var_os(CHILD).is_none() {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let cli = root.join("codex");
            std::fs::write(
                &cli,
                r#"#!/usr/bin/env node
if (process.argv.includes("--version")) { console.log("codex-cli 0.180.0"); process.exit(0) }
const fs = require("node:fs")
const send = frame => console.log(JSON.stringify({jsonrpc:"2.0",...frame}))
let turns = 0
require("node:readline").createInterface({input:process.stdin}).on("line", line => {
  let {id,method,params} = JSON.parse(line)
  if (id === undefined) return
  if (method === "initialize") return send({id,result:{userAgent:"fixture"}})
  if (method === "thread/start" || method === "thread/resume")
    return send({id,result:{thread:{id:"mock"},approvalPolicy:params.approvalPolicy,
      approvalsReviewer:"user",sandbox:{type:"dangerFullAccess"}}})
  if (method === "turn/start") {
    const turn = {id:String(++turns)}
    fs.appendFileSync(__dirname+"/turns",line+"\n")
    send({id,result:{turn}})
    send({method:"turn/started",params:{threadId:"mock",turn}})
    const finish = () => send({method:"turn/completed",params:{threadId:"mock",turn:{...turn,status:"completed"}}})
    if (turns > 1) return finish()
    const release = () => {
      if (!fs.existsSync(__dirname+"/release")) return
      watch.close()
      finish()
    }
    const watch = fs.watch(__dirname,release).unref()
    release()
  } else send({id,result:{}})
})
"#,
            )
            .unwrap();
            std::fs::set_permissions(cli, std::fs::Permissions::from_mode(0o700)).unwrap();
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    std::thread::current().name().unwrap(),
                    "--nocapture",
                ])
                .env_clear()
                .env("PATH", std::env::var_os("PATH").unwrap())
                .env("TMPDIR", root)
                .env("MOMO_HEADLESS", "1")
                .env(CHILD, root)
                .env("HOME", root)
                .env("USERPROFILE", root)
                .env("MOMO_TEST_MOMO_HOME", root)
                .env("MOMO_TEST_CLI_DIRS", root)
                .current_dir(root)
                .output()
                .unwrap();
            let out = String::from_utf8_lossy(&child.stdout);
            assert!(
                child.status.success() && out.contains("1 passed"),
                "{out}\n{}",
                String::from_utf8_lossy(&child.stderr)
            );
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path();
        let backend = crate::agent::BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex);
        std::fs::create_dir_all(profile.join("accounts/codex/fixture")).unwrap();
        std::fs::write(profile.join("accounts.json"), json!({"version":2,"revision":1,"accounts":[{
            "id":"fixture","kind":"provider_cli","backend":backend,"label":"fixture","enabled":true,
            "status":{"state":"ready"},"createdAtMs":1,"updatedAtMs":1,
            "storageSpec":{"kind":"managed_cli_home","isolated":true,"relative_dir":"codex/fixture","env_var":"CODEX_HOME","secret_ref":"fixture"},
            "cachedModels":[{"id":"gpt-6.2-sol","name":"Fixture","provider":"openai","reasoning":true,"reasoningEfforts":["low","high","max"]}]
        }]}).to_string()).unwrap();
        crate::accounts::configure_profile_dir(profile);
        crate::server::registry();
        let (events, frames, rx) = Events::capture();
        let mut wire = Loopback::open(profile, events.clone(), web::peer_request).await;
        let _fixture = sessions::Fixture::new(profile, events.clone(), frames, rx, wire.id);
        let _control = managed::tests::control(profile, profile, &events);
        let _holder = peer::test_owner(events, profile.to_owned()).await;
        let open = wire
            .request(
                "tab.open",
                json!({"rtab":"fresh","fresh":true,"cwd":profile,"backend":backend}),
            )
            .await;
        assert_eq!(open["ok"], true, "{open}");
        let start = wire.request("tab.start", json!({"rtab":"fresh"})).await;
        assert_eq!(start["ok"], true, "{start}");
        loop {
            let status = wire.tab_event("fresh", "status").await;
            assert_ne!(status["status"], "error", "{status}");
            if status["status"] == "ready" {
                break;
            }
        }
        async fn command(wire: &mut Loopback, command: Value) -> Value {
            let answer = wire
                .request("tab.command", json!({"rtab":"fresh","command":command}))
                .await;
            assert_eq!(answer["result"]["success"], true, "{answer}");
            answer["result"]["data"].clone()
        }
        async fn finished(wire: &mut Loopback) {
            loop {
                let batch = wire.tab_event("fresh", "events").await;
                if batch
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|v| v["type"] == "agent_end")
                {
                    break;
                }
            }
        }
        // Only the CLI is scripted. Open a new hosted lane beside the fixture's
        // window, send immediately, then change the next turn while this one runs.
        let root = std::path::PathBuf::from(std::env::var_os(CHILD).unwrap());
        let pick = |level: &str| json!({"type":"set_thinking_level","level":level});
        let prompt = |message: &str| json!({"type":"prompt","message":message});
        command(&mut wire, pick("max")).await;
        command(&mut wire, prompt("first")).await;
        let state = command(&mut wire, json!({"type":"get_state"})).await;
        assert_eq!(state["isStreaming"], true, "{state}");
        assert_eq!(state["thinkingConfigured"], "max");
        command(&mut wire, pick("high")).await;
        std::fs::write(root.join("release"), b"").unwrap();
        finished(&mut wire).await;
        command(&mut wire, prompt("second")).await;
        finished(&mut wire).await;
        let frames = std::fs::read_to_string(root.join("turns")).unwrap();
        let efforts: Vec<_> = frames
            .lines()
            .map(|line| {
                let frame: Value = serde_json::from_str(line).unwrap();
                frame["params"]["effort"].clone()
            })
            .collect();
        assert_eq!(efforts, ["max", "high"]);
        let close = wire.request("tab.close", json!({"rtab":"fresh"})).await;
        assert_eq!(close["ok"], true);
        peer::test_close().await;
    }

    #[tokio::test]
    async fn paired_picks_reach_both_devices_and_reconnect_reads_the_host_selection() {
        let Some(home) = isolated_peer_home(std::thread::current().name().unwrap()) else {
            return;
        };
        let _lock = crate::ipc::TEST_LOCK.lock().await;
        crate::server::registry();
        let (events, frames, rx) = Events::capture();
        let mut left = Loopback::open(home.path(), events.clone(), web::peer_request).await;
        let mut right = left.second_peer().await;
        let _fixture = sessions::Fixture::new(home.path(), events.clone(), frames, rx, left.id);
        let state = std::sync::Arc::new(std::sync::Mutex::new(None));
        let mut seen = peer::test_owner_state(events, home.path().into(), state.clone()).await;
        let open =
            json!({"sessionRef":"/test/held.jsonl","ownerDeviceId":left.host,"rtab":"shared"});
        for device in [&mut left, &mut right] {
            let answer = device.request("tab.open", open.clone()).await;
            assert_eq!(answer["result"]["attached"], true, "{answer}");
        }
        let expected = || {
            let mut snapshot = state.lock().unwrap().clone().unwrap();
            snapshot["cwd"] = json!(home.path());
            snapshot
        };
        let read = json!({"rtab":"shared","command":{"type":"get_state"}});
        for (reverse, model, level) in [
            (false, "gpt-6.3-astra", "max"),
            (true, "gpt-6.2-sol", "high"),
        ] {
            let (sender, observer) = if reverse {
                (&mut right, &mut left)
            } else {
                (&mut left, &mut right)
            };
            for command in [
                json!({"type":"set_model","modelId":model}),
                json!({"type":"set_thinking_level","level":level}),
            ] {
                let result = sender
                    .request("tab.command", json!({"rtab":"shared","command":command}))
                    .await;
                assert_eq!(result["result"]["success"], true, "{result}");
                let mut delivered = seen.recv().await.unwrap();
                while delivered["type"] == "next_prompt_shown" {
                    delivered = seen.recv().await.unwrap();
                }
                assert_eq!(delivered, command);
                // Substitute only the adapter. The paired router, session lookup and fanout are real.
                let change = {
                    let mut held = state.lock().unwrap();
                    let data = held.as_mut().unwrap();
                    if delivered["type"] == "set_model" {
                        data["model"] = json!({"id":model});
                        json!({"type":"model_changed"})
                    } else {
                        data["thinkingConfigured"] = json!(level);
                        data["thinkingLevel"] = json!(level);
                        json!({"type":"thinking_level_changed","configured":level,"thinkingLevel":level})
                    }
                };
                peer::test_owner_events(vec![change.clone()]).await;
                for device in [&mut *sender, &mut *observer] {
                    assert_eq!(device.tab_event("shared", "events").await, json!([change]));
                    let result = device.request("tab.command", read.clone()).await;
                    assert_eq!(result["result"]["data"], expected());
                }
            }
            // Speed has no model or thinking event. The host must prompt the
            // other computer to reread the same tab even without local viewers.
            for (kind, enabled) in [
                ("set_fast_mode", true),
                ("set_ultrafast_mode", true),
                ("set_fast_mode", false),
            ] {
                let command = json!({"type":kind,"enabled":enabled});
                let result = sender
                    .request("tab.command", json!({"rtab":"shared","command":command}))
                    .await;
                assert_eq!(result["result"]["success"], true, "{result}");
                assert_eq!(seen.recv().await.unwrap(), command);
                {
                    let mut held = state.lock().unwrap();
                    let data = held.as_mut().unwrap();
                    data["fastModeEnabled"] = json!(enabled);
                    data["ultrafastEnabled"] = json!(kind == "set_ultrafast_mode");
                }
                for device in [&mut *observer, &mut *sender] {
                    assert_eq!(
                        device.tab_event("shared", "configUpdate").await,
                        json!({"type":"config_update","modes":true})
                    );
                    let result = device.request("tab.command", read.clone()).await;
                    assert_eq!(result["result"]["data"], expected());
                }
            }
            observer.reconnect().await;
            let answer = observer.request("tab.open", open.clone()).await;
            assert_eq!(answer["result"]["attached"], true, "{answer}");
            let result = observer.request("tab.command", read.clone()).await;
            assert_eq!(result["result"]["data"], expected());
        }
        for device in [&mut left, &mut right] {
            let result = device.request("tab.close", json!({"rtab":"shared"})).await;
            assert_eq!(result["ok"], true);
        }
        peer::test_close().await;
    }

    #[tokio::test]
    async fn folders_cross_devices_only_for_the_call_and_the_session_they_are_for() {
        use crate::remote::devices::routes::LoopbackNetwork;
        let Some(home) = isolated_peer_home(std::thread::current().name().unwrap()) else {
            return;
        };
        let _lock = crate::ipc::TEST_LOCK.lock().await;
        crate::server::registry();
        let root = home.path().canonicalize().unwrap();
        let (events, frames, rx) = Events::capture();
        let mut net = LoopbackNetwork::open_as(&root, events.clone()).await;
        net.devices[0].bind_desktop(web::peer_request);
        let profile = root.join("a");
        let host = net.devices[0].id;
        let _fixture = sessions::Fixture::new(&profile, events.clone(), frames, rx, host);
        let _seen = peer::test_owner(events, profile).await;
        net.connect(1).await;
        Box::pin(crate::pool::test_folders(&mut net, &root)).await;
        peer::test_close().await;
    }

    #[tokio::test]
    async fn paired_tab_binds_one_local_lane_replays_status_and_cannot_drive_another_tab() {
        let _lock = crate::ipc::TEST_LOCK.lock().await;
        crate::server::registry();
        let home = tempfile::tempdir().unwrap();
        // This folder also serves as the host profile. Windows quota commits use
        // verbatim paths, where forward slashes are not directory separators.
        let bot = home.path().join(".momo").join("bots").join("유유");
        std::fs::create_dir_all(&bot).unwrap();
        let (events, frames, rx) = Events::capture();
        let mut wire = Loopback::open(&bot, events.clone(), web::peer_request).await;
        let _fixture = sessions::Fixture::new(&bot, events.clone(), frames, rx, wire.id);
        let mut seen = peer::test_owner(events, bot.clone()).await;
        let open = json!({"sessionRef":"/test/held.jsonl","ownerDeviceId":wire.host,"rtab":"r1"});
        let denied = wire
            .request(
                "tab.open",
                json!({"sessionRef":"/test/held.jsonl","ownerDeviceId":"another","rtab":"r1"}),
            )
            .await;
        assert_eq!(denied["error"]["code"], "remote_blocked");
        let opened = wire.request("tab.open", open.clone()).await;
        assert_eq!(opened["result"]["viewing"], true, "{opened}");
        assert_eq!(opened["result"]["attached"], true);
        assert_eq!(wire.event("tab.event").await["name"], "run");
        let status = wire.event("tab.event").await;
        assert_eq!(status["arg"]["status"], "ready");
        assert_eq!(
            wire.event("tab.event").await["arg"]["sessionFile"],
            "/test/held.jsonl"
        );
        // The chat hears that somebody shows it now, before any command of the viewer.
        assert_eq!(
            seen.recv().await.unwrap(),
            json!({"type":"next_prompt_shown","shown":true})
        );
        // A viewer may read reply images before starting a command on this lane.
        let shot = check_paired_images(&mut wire, &bot, home.path()).await;
        peer_services::tests::check(&mut wire, &bot).await;
        let start = wire.request("tab.start", json!({"rtab":"r1"})).await;
        assert_eq!(start["ok"], true, "{start}");
        let state = wire
            .request(
                "tab.command",
                json!({"rtab":"r1","command":{"type":"get_state","id":"state-1"}}),
            )
            .await;
        assert_eq!(
            state["result"]["data"]["sessionFile"], "/test/held.jsonl",
            "{state}"
        );
        assert_eq!(state["result"]["id"], "state-1");
        // A paired selection belongs to the mapped host tab. A nonexistent account is
        // refused by the registry, never forwarded to the live lane as stock set_model.
        let switched = wire
            .request(
                "tab.command",
                json!({"rtab":"r1","command":{
                    "type":"set_model","id":"pick-1","accountId":"removed-account",
                    "modelId":"model","tabId":"spoofed-tab"
                }}),
            )
            .await;
        assert_eq!(switched["result"]["id"], "pick-1");
        assert_eq!(switched["result"]["success"], false, "{switched}");
        assert_eq!(switched["result"]["code"], "switch_failed");
        assert_ne!(switched["result"]["error"], "tab_not_found");
        assert!(seen.try_recv().is_err());
        // A peer's worker sweep can confirm delivery on the same bound lane.
        let receipt = json!({"type":"agent_control_sent","marks":["[momo dispatch d1:"]});
        let answer = wire
            .request("tab.command", json!({"rtab":"r1","command":receipt}))
            .await;
        assert_eq!(answer["result"]["success"], true, "{answer}");
        assert_eq!(seen.try_recv().unwrap(), receipt);
        let denied = wire
            .request("tab.command", json!({"rtab":"missing","command":receipt}))
            .await;
        assert_ne!(denied["ok"], true);
        assert!(seen.try_recv().is_err());
        // An attached view can send an aside, but cannot turn a person's
        // existing session into a worker or select a different lane.
        let aside = json!({"type":"agent_control_aside","message":"스풋게임즈"});
        let reply = wire
            .request("tab.command", json!({"rtab":"r1","command":aside}))
            .await;
        assert_eq!(reply["result"]["success"], true, "{reply}");
        assert_eq!(seen.try_recv().unwrap(), aside);
        let mark = json!({"type":"agent_control_worker","from":"모모","worktree":false});
        let denied = wire
            .request("tab.command", json!({"rtab":"r1","command":mark}))
            .await;
        assert_eq!(denied["error"]["code"], "remote_blocked", "{denied}");
        assert!(seen.try_recv().is_err());
        // These GUI requests must reach the mapped adapter once. The native
        // lane owns the result, including thinking, without an OMP bridge.
        for command in [
            json!({"type":"set_fast_mode","enabled":true}),
            json!({"type":"set_ultrafast_mode","enabled":false}),
            json!({"type":"set_thinking_level","level":"high"}),
            json!({"type":"set_model","modelId":"next"}),
        ] {
            let mut request = command.clone();
            request["id"] = json!("setting");
            request["tabId"] = json!("spoofed-tab");
            let answer = wire
                .request("tab.command", json!({"rtab":"r1","command":request}))
                .await;
            assert_eq!(answer["result"]["success"], true, "{answer}");
            assert_eq!(answer["result"]["id"], "setting");
            assert_eq!(seen.try_recv().unwrap(), command);
        }
        check_tab_refusals(&mut wire, &bot).await;
        let denied = wire
            .request(
                "tab.command",
                json!({"rtab":"r1","command":{"type":"next_prompt_set"}}),
            )
            .await;
        assert_eq!(denied["error"]["code"], "remote_blocked");
        let spoof = wire
            .request(
                "tab.command",
                json!({"rtab":"paired-holder","command":{"type":"prompt","message":"never"}}),
            )
            .await;
        assert_eq!(spoof["error"]["code"], "unknown_tab");
        let turn = json!({"rtab":"r1","command":{"type":"prompt","message":"hello","deliveryId":"only-once-on-held"}});
        for _ in 0..2 {
            let answer = wire.request("tab.command", turn.clone()).await;
            assert_eq!(answer["result"]["success"], true, "{answer}");
        }
        assert_eq!(seen.recv().await.unwrap()["message"], "hello");
        assert!(seen.try_recv().is_err());
        wire.reconnect().await;
        let detached = wire.request("tab.command", turn.clone()).await;
        assert_eq!(detached["error"]["code"], "unknown_tab");
        let detached = wire.request("fs.readImage", shot.clone()).await;
        assert_eq!(detached["error"]["code"], "unknown_tab");
        let rebound = wire.request("tab.open", open.clone()).await;
        assert_eq!(rebound["result"], opened["result"]);
        let restored = wire.request("fs.readImage", shot).await;
        assert_eq!(
            restored["result"]["dataUrl"],
            "data:image/png;base64,iVBORw0KGgo="
        );
        assert_eq!(
            wire.tab_event("r1", "session").await["sessionFile"],
            "/test/held.jsonl"
        );
        let close = wire.request("tab.close", json!({"rtab":"r1"})).await;
        assert_eq!(close["ok"], true, "{close}");
        let gone = wire.request("tab.command", turn).await;
        assert_eq!(gone["error"]["code"], "unknown_tab");
        let fresh = wire
            .request("tab.open", json!({"cwd":bot,"rtab":"r2","fresh":true}))
            .await;
        assert_eq!(fresh["result"]["attached"], false, "{fresh}");
        assert_eq!(fresh["result"]["viewing"], false);
        let (bridge, mut calls) = crate::sidecar::register_test_bridge_lane("paired-worker-bridge");
        peer::test_worker_bridge(wire.peer.clone(), "r2".into()).await;
        Box::pin(peer::test_project_change(&mut wire)).await;
        let mut managed = mark.clone();
        managed["managed"] = json!(true);
        let denied = wire
            .request("tab.command", json!({"rtab":"r2","command":managed}))
            .await;
        assert_eq!(denied["error"]["code"], "remote_blocked");
        let worker = wire
            .request(
                "tab.command",
                json!({"rtab":"r2","command":mark,"reportOpener":"paired-holder"}),
            )
            .await;
        assert_eq!(worker["result"]["success"], true, "{worker}");
        assert_eq!(
            calls.try_recv().unwrap(),
            (
                "agent_control.worker".into(),
                json!({"from":"모모","worktree":false})
            )
        );
        peer::test_worker_reports(&mut wire).await;
        peer::test_finish(wire.peer.clone(), "r2".into()).await;
        let late = wire
            .request("tab.command", json!({"rtab":"r2","command":mark}))
            .await;
        assert_eq!(late["error"]["code"], "remote_blocked");
        assert!(calls.try_recv().is_err());
        crate::sidecar::unregister_test_lane("paired-worker-bridge");
        bridge.abort();
        let initial = wire.tab_event("r2", "status").await["hostTurn"].take();
        let end = wire.tab_event("r2", "events").await[1]["hostTurn"].take();
        assert_eq!(initial["turn"], 0);
        assert_eq!(end["turn"], 1);
        let stale = wire
            .request(
                "tab.closeIfIdle",
                json!({"rtab":"r2","expectedTurn":initial}),
            )
            .await;
        assert_eq!(stale["result"], false);
        let close = wire
            .request("tab.closeIfIdle", json!({"rtab":"r2","expectedTurn":end}))
            .await;
        assert_eq!(close["result"], true, "{close}");
        wire.revoke();
        let revoked = wire.request("tab.open", open).await;
        assert_eq!(revoked["error"]["code"], "remote_blocked");
        peer::test_hosted_caller().await;
        peer::test_close().await;
    }
}
