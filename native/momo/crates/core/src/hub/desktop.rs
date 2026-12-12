//! The native generation's service connection. The same handlers that a hosted launch
//! drives over stdio run directly here. Its events stay in the core: in particular a
//! secret or an unredacted conclusion must never be forwarded as a shell event.
mod disk;
mod memory;
mod schedules;
pub(crate) use memory::memory_launch;
pub(crate) use schedules::{routine_activity, wake_done};
mod web;
pub(crate) use web::{WEB_LAYOUT, save_web_layout};
mod page;

use crate::server::{Call, Events, Fault, PushCall, Registry, Scope};
use momo_base::relock::Relock;
use serde_json::{Value, json, value::to_raw_value};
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
    scope: Scope,
    devices: OnceLock<u64>,
    memory: memory::State,
    web: web::Host,
    runs: schedules::Runs,
}
struct Desktop {
    services: Arc<Services>,
    _frames: mpsc::UnboundedSender<crate::wire::Frame>,
    pump: JoinHandle<()>,
}

pub(crate) async fn call_desktop(method: &str, params: Value) -> R<Value> {
    let services = ACTIVE.relock().as_ref().map(|d| d.services.clone());
    if let Some(svc) = services {
        return svc.call(method, params).await;
    }
    Err(Fault::new(
        "desktop_closed",
        "Desktop services have stopped",
    ))
}

pub(super) fn open_disk(profile: &Path, opts: &Value) -> R<()> {
    disk::bind();
    let file = profile.join("logs/gui-runtime.jsonl");
    let context = crate::logs::runtime::Context {
        app_version: opts["appVersion"].as_str().unwrap_or_default().to_owned(),
        platform: opts["platform"].as_str().unwrap_or_default().to_owned(),
        pid: std::process::id().into(),
        window_id: None,
        cwd: None,
    };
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
    let (frames, rx) = mpsc::unbounded_channel();
    let services = Arc::new(Services {
        shell,
        profile,
        opts,
        events: Events::new(&frames),
        scope: Scope::detached(),
        devices: OnceLock::new(),
        memory: Default::default(),
        web: Default::default(),
        runs: Default::default(),
    });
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
            d.stop().await;
        }
    }
    opened
}

/// A different private client disconnecting must never stop the desktop.
pub(crate) async fn close(ending: &Events) {
    if ACTIVE.relock().is_none() {
        return;
    }
    let _change = CHANGE.lock().await;
    let closing = ACTIVE
        .relock()
        .take_if(|d| d.services.shell.same_output(ending));
    if let Some(d) = closing {
        d.stop().await;
    }
}

impl Desktop {
    async fn stop(self) {
        let svc = &self.services;
        svc.scope.cancel();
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
    }
}

impl Services {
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
        self.call(
            "sessions.watch",
            json!({"index":"desktop","root":momo_base::fs::path::omp_agent_dir().join("sessions"),
                "profile":self.profile,"wslProfile":self.profile}),
        )
        .await?;
        let id = self.open_web().await?;
        self.open_memory(&id).await?;
        let schedules = self.open_schedules().await?;
        self.call(
            "cliTools.subscribe",
            json!({"userData":self.profile,"scheduled":self.opts["scheduled"]["cliTools"] == true}),
        )
        .await?;
        let devices = self.devices.get().expect("opened devices");
        self.call("remote.devices.start", json!({"devices":devices}))
            .await?;
        Ok(
            json!({"devices":devices,"memsync":crate::memsync::started(1,&self.events),"mobileWeb":crate::tailscale::mobile_state()?["enabled"],"schedules":schedules["schedules"].as_array().map(Vec::len)}),
        )
    }
    fn links(&self) -> Option<Arc<crate::remote::devices::Devices>> {
        crate::remote::devices::instance(*self.devices.get()?)
    }

    async fn listen(self: Arc<Self>, mut receiver: mpsc::UnboundedReceiver<crate::wire::Frame>) {
        let mut pending = JoinSet::new();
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
            match name {
                "sessions.changed" | "sessions.nativeChanged" | "sessions.watching"
                    if data["index"] == "desktop" =>
                {
                    super::post(crate::pool::sessions_changed);
                }
                "updateFeed.downloadProgress" => crate::app_update::desktop_progress(data),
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
                    if let Some(owner) = self.links() {
                        pending.spawn(async move {
                            if let Ok(state) = owner.settings_state().await {
                                broadcast("remote:state", state);
                            }
                        });
                    }
                }
                "web.call" => self.web_call(&mut pending, data, bin),
                "web.resync" => self.resync(&mut pending, data),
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

fn broadcast(channel: &str, data: Value) {
    crate::pages::send(&crate::web::router::paired_windows(), channel, &data);
    momo_base::ipc::pages::broadcast(channel, data);
}

async fn dispatch(method: &str, params: Value, events: Events) -> R<Value> {
    let handler = HANDLERS
        .get()
        .and_then(|r| r.get(method))
        .ok_or_else(|| Fault::new("no_handler", method))?;
    let reply = handler(Call {
        params: to_raw_value(&params).map_err(Fault::internal)?,
        bin: None,
        events,
        scope: Scope::detached(),
    })
    .await?;
    serde_json::from_str(reply.result.get()).map_err(Fault::internal)
}
