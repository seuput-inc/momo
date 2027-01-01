//! One paired-device book, attribution policy and Tailscale binding per shell profile.
//! The HTTP listener exists only when Mobile web asks for it. The devices gate and
//! settings page must also work while serving is off.
use super::*;
use std::collections::HashMap;
use std::time::Duration;

pub(super) fn config() -> &'static Value {
    static CONFIG: OnceLock<Value> = OnceLock::new();
    CONFIG.get_or_init(|| {
        serde_json::from_str(include_str!(
            "../../../../remote/src/web/desktop-policy.json"
        ))
        .expect("paired page policy")
    })
}

#[derive(Default)]
pub(super) struct Host {
    registration: tokio::sync::Mutex<()>,
    windows: Mutex<HashMap<String, i64>>,
    /// Window ids handed out so far: one a removed device had is never another device's.
    made: std::sync::atomic::AtomicI64,
    publication: tokio::sync::Mutex<Option<Value>>,
    awake: OnceLock<u64>,
    tailnet: OnceLock<u64>,
    sweep: Mutex<Option<JoinHandle<()>>>,
}

pub(crate) const WEB_LAYOUT: u64 = 5;

pub(crate) fn save_web_layout(win: i64, layout: &Value) -> R<()> {
    let svc = active();
    if let Some(svc) = svc {
        let device = svc
            .web
            .windows
            .relock()
            .iter()
            .find_map(|(k, v)| (*v == win).then(|| k.clone()));
        if let Some(device) = device {
            crate::web::layouts::save_desktop(&svc.profile, device, layout)?;
        }
    }
    Ok(())
}

/// Gives the paired phones' and browsers' tabs back, once the desktop's own windows have theirs.
pub(crate) async fn restore_devices() {
    if let Some(svc) = active() {
        svc.restore_devices().await;
    }
}

async fn checked_layout(profile: PathBuf, device: &str) -> R<Value> {
    let value = crate::web::layouts::read_desktop(&profile, device)?;
    if value.is_null() {
        return Ok(value);
    }
    let bots = json!({"root":momo_base::paths::bots_root(&momo_base::paths::momo_home()),"file":profile.join("bots.json")});
    let params = to_raw_value(&json!({"value":value,"bots":bots})).map_err(Fault::internal)?;
    let (send, recv) = tokio::sync::oneshot::channel();
    super::super::post(move || {
        super::super::spawn(async move {
            let result = match (crate::pool::layout::KIND.call)(WEB_LAYOUT, "sanitize", &params) {
                super::super::Outcome::Now(result) => result,
                super::super::Outcome::Later(work) => work.await,
            };
            let _ = send.send(result);
        })
    });
    Ok(recv.await.map_err(Fault::internal)??["layout"].take())
}

impl Host {
    pub(super) fn window(&self, device: &Value) -> Option<i64> {
        self.windows.relock().get(device.as_str()?).copied()
    }

    /// The host role's keep-awake policy, once opened (`awake.rs` asks the shell for its blocker).
    pub(super) fn awake_policy(&self) -> Option<u64> {
        self.awake.get().copied()
    }
}

pub(super) async fn pool(method: &'static str, params: Value) -> R<Value> {
    let (send, recv) = tokio::sync::oneshot::channel();
    super::super::post(move || {
        super::super::spawn(async move {
            let _ = send.send(crate::tools::run_pool(method, params).await);
        })
    });
    recv.await.map_err(Fault::internal)?
}

// GUI launches on macOS usually inherit no shell HOSTNAME variable.
async fn computer_name() -> String {
    let mut name = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_default();
    #[cfg(target_os = "macos")]
    if name.is_empty()
        && let Ok(output) = tokio::process::Command::new("/bin/hostname").output().await
        && output.status.success()
    {
        name = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    }
    if name.to_ascii_lowercase().ends_with(".local") {
        name.truncate(name.len() - 6);
    }
    if name.is_empty() {
        "Momo".to_owned()
    } else {
        name
    }
}

/// A local deletion is positive evidence. A closed or absent tab, a remote
/// tombstone and a pending or completed handoff say nothing about expiry.
fn deleted_owners(tombstones: &[Value], open: &Value) -> std::collections::HashSet<String> {
    use crate::agent::BackendId;
    let Some(open) = open
        .as_array()
        .filter(|paths| paths.iter().all(Value::is_string))
    else {
        return Default::default();
    };
    tombstones
        .iter()
        .filter_map(|row| {
            if row.get("device").is_some()
                || row.get("handoff").is_some()
                || open.contains(&row["path"])
            {
                return None;
            }
            let session = row["path"].as_str().filter(|path| !path.is_empty())?;
            let backend = match row.get("backend") {
                None => BackendId::Omp,
                Some(value) => serde_json::from_value(value.clone()).ok()?,
            };
            Some(crate::web::uploads::owner(
                backend.canonical_name(),
                session,
            ))
        })
        .collect()
}

async fn sweep_uploads(profile: &Path, opts: &Value) {
    use crate::web::uploads;
    let deleted = crate::sessions::deleted::list();
    if deleted.is_empty() {
        return;
    }
    let Ok(open) = pool("windowSessionFiles", json!({})).await else {
        return;
    };
    let now = crate::clock::now_ms() as i64;
    let removed = uploads::open(profile)
        .sweep_deleted(now, uploads::TTL_MS, deleted_owners(&deleted, &open))
        .await;
    if removed.count != 0 {
        let (file, context) = runtime_log(profile, opts);
        let report = upload_report(now, &removed);
        let _ = tokio::task::spawn_blocking(move || {
            crate::logs::runtime::append(&file, &report, &context);
        })
        .await;
    }
}

fn upload_report(now: i64, removed: &crate::web::uploads::Removed) -> Value {
    json!({
        "source": "disk-care",
        "message": "Expired uploads removed",
        "details": {"at": now, "count": removed.count, "bytes": removed.bytes, "reason": "expired_deleted_sessions"}
    })
}

impl Services {
    fn mobile_params(&self) -> Value {
        json!({"platform":match self.opts["platform"].as_str(){Some("win32")=>"win32",Some("darwin")=>"darwin",_=>"other"},
            "service":1,"token":1,"desktopPrefs":self.profile.join("prefs.json")})
    }
    pub(super) async fn open_web(&self) -> R<String> {
        let cfg = config();
        let user = json!({"userData":self.profile});
        self.call("web.devices.open", user.clone()).await?;
        self.call(
            "web.settings.open",
            json!({"host":1,"userData":self.profile,"presets":cfg["presets"]}),
        )
        .await?;
        let mut mobile = self.mobile_params();
        mobile["env"] = json!(crate::tools::ipc::spawn_env_map(false).await);
        self.call("mobileWeb.start", mobile).await?;
        let identity = self.call("remote.identity", user.clone()).await?;
        let id = identity["deviceId"]
            .as_str()
            .ok_or_else(|| Fault::internal("Missing device identity"))?;
        let tailnet = self
            .call("remote.tailnet.open", json!({"nativeAccess":true}))
            .await?;
        if let Some(id) = tailnet["tailnet"].as_u64() {
            let _ = self.web.tailnet.set(id);
        }
        let awake = self.call("keepAwake.open", json!({})).await?;
        if let Some(policy) = awake["policy"].as_u64() {
            let _ = self.web.awake.set(policy);
        }
        let prefs = self.profile.join("prefs.json");
        let name = computer_name().await;
        let opened=self.call("remote.devices.open",json!({
            "knownCodes":crate::remote::devices::tabs::known_codes(),"identity":id,"appVersion":self.opts["appVersion"],"userData":self.profile,
            "prefsFile":prefs,"hostName":name,
            "nativeAccess":true,"tailnet":tailnet["tailnet"],"keepAwake":awake["policy"],
            "loopback":self.opts["testRemoteLoopback"] == true,
            "keepAwakeEnabled":crate::prefs::get(&prefs.to_string_lossy(),"keepAwakeWhileWorking")?!=Some(Value::Bool(false)),
            "portSetting":std::env::var("MOMO_REMOTE_PORT").ok()
        })).await?;
        let devices = opened["devices"]
            .as_u64()
            .ok_or_else(|| Fault::internal("Missing devices service"))?;
        let _ = self.devices.set(devices);
        // The switch above was read from the file: a toggle since then, and the running devices, reach the role now.
        self.awake_host_opened();
        if let Some(owner) = crate::remote::devices::instance(devices) {
            owner.bind_desktop(peer_request);
        }
        let scope = self.scope.clone();
        let profile = self.profile.clone();
        let opts = self.opts.clone();
        *self.web.sweep.relock() = Some(tokio::spawn(async move {
            let mut every = tokio::time::interval(Duration::from_secs(3600));
            loop {
                tokio::select! {
                    biased;
                    _=scope.on_cancel()=>break,
                    _ = every.tick() => sweep_uploads(&profile, &opts).await,
                }
            }
        }));
        Ok(id.to_owned())
    }

    pub(super) async fn stop_web(&self) {
        let sweep = self.web.sweep.relock().take();
        if let Some(sweep) = sweep {
            let _ = sweep.await;
        }
        if let Some(&id) = self.web.tailnet.get() {
            crate::remote::tailnet::close_desktop(id);
        }
        // The listener ends first: until it has, it answers the pages that reconnect, and the accounts it lets in are
        // the mobile service's. Without that service it told every paired page its account is not allowed, and the
        // page left for the pairing screen instead of waiting for the next start.
        let _guard = self.web.publication.lock().await;
        let _ = self.call("web.stop", json!({"host":1})).await;
        let _ = self.call("mobileWeb.dispose", self.mobile_params()).await;
        self.push("web.settings.close", json!({"host":1}), None);
        if let Some(id) = self.web.awake.get() {
            let _ = self.call("keepAwake.dispose", json!({"policy":id})).await;
        }
        let _register = self.web.registration.lock().await;
        let windows = std::mem::take(&mut *self.web.windows.relock());
        for (_, win) in windows {
            self.push("web.window", json!({"win":win}), None);
        }
    }

    pub(super) async fn mobile(&self, data: &Value) -> R<Value> {
        let op = data["op"].as_str().unwrap_or_default();
        match op {
            "serverStart" | "serverConfigure" | "serverStop" => {
                let mut address = self.web.publication.lock().await;
                if self.scope.cancelled() {
                    return Err(Fault::cancelled());
                }
                if op == "serverStop" {
                    *address = None;
                    return self.call("web.stop", json!({"host":1})).await;
                }
                if op == "serverConfigure" {
                    let policy = json!({"host":data["host"],"publicPort":data["publicPort"],"secure":data["secure"],"servePrefix":data["servePrefix"]});
                    self.push("web.configure", json!({"host":1,"address":policy}), None);
                    *address = Some(policy);
                    return Ok(Value::Null);
                }
                let mut params = json!({"host":1,"userData":self.profile,"nativeAccess":true,"port":47831,
                    "staticRoot":self.opts["staticRoot"],"buildMeta":config()["buildMeta"],"router":config(),"address":*address});
                let secret = self
                    .call("web.secret", json!({"userData":self.profile}))
                    .await?;
                let started = match self.call("web.start", params.clone()).await {
                    Err(f) if f.code == "EADDRINUSE" => {
                        params["port"] = json!(0);
                        self.call("web.start", params).await
                    }
                    result => result,
                }?;
                // A request bearing the secret that arrives before Serve has
                // confirmed its address gets a retryable response.
                if address.is_none() {
                    let policy = json!({"host":"127.0.0.1","publicPort":started["port"],"secure":false,"servePrefix":null,"pendingPrefix":secret["secret"]});
                    self.push("web.configure", json!({"host":1,"address":policy}), None);
                    *address = Some(policy);
                }
                Ok(started)
            }
            "serveSecret" => Ok(self
                .call("web.secret", json!({"userData":self.profile}))
                .await?["secret"]
                .take()),
            "openSystemSettings" | "openExternal" => {
                let url = if op == "openExternal" {
                    data["url"].clone()
                } else if cfg!(windows) {
                    json!("ms-settings:network-vpn")
                } else {
                    json!("x-apple.systempreferences:com.apple.preference.security")
                };
                crate::ipc::shell_request("shell.openExternal", &json!({"url":url})).await
            }
            "install" => crate::tools::install_tailscale().await,
            "cancelInstall" => {
                crate::tools::cancel_tailscale();
                Ok(Value::Null)
            }
            _ => Err(Fault::invalid_params("Unknown Mobile web operation")),
        }
    }

    pub(super) async fn hook(&self, data: &Value) -> R<Value> {
        if data["kind"] != "hook" {
            return Err(Fault::invalid_params("Unknown web edge operation"));
        }
        self.call("schedules.webhook",json!({"service":"desktop","id":data["id"],"bearer":data["bearer"],"headers":data["headers"],"body":data["body"]})).await
    }

    pub(super) async fn remote(&self, data: &Value) -> R<Value> {
        match data["kind"].as_str() {
            Some("open") if data["host"].as_u64() == self.devices.get().copied() => {
                Ok(json!({"hello":{
                "platform":self.opts["platform"],"home":std::env::home_dir().unwrap_or_default(),
                "sep":std::path::MAIN_SEPARATOR_STR,"ompVersion":crate::stock::desktop_env().get("OMP_VERSION")}}))
            }
            _ => Err(Fault::invalid_params("Unknown remote operation")),
        }
    }

    /// A phone or browser is paired no more (removed, or its pairing ran out): its window goes as a closed one does,
    /// and so does what this computer kept for it, its tabs to restore, uploads, file links and draft pictures.
    pub(super) async fn device_removed(&self, device: &str) {
        if device.is_empty() {
            return;
        }
        let win = {
            let _register = self.web.registration.lock().await;
            self.web.windows.relock().remove(device)
        };
        if let Some(win) = win {
            let _ = pool("windowClosed", json!({"win":win})).await;
            self.push("web.window", json!({"win":win}), None);
        }
        if let Err(fault) =
            crate::web::layouts::save_desktop(&self.profile, device.to_owned(), &Value::Null)
        {
            eprintln!(
                "momo-core: a removed device's tabs stay stored: {}",
                fault.code
            );
        }
        let owned = json!({"userData":self.profile,"deviceId":device});
        self.push("web.blobs.releaseDevice", owned.clone(), None);
        let pictures = json!({"root":self.profile.join("draft-pictures"),"deviceId":device});
        let (uploads, pictures) = tokio::join!(
            self.call("web.uploads.removeDevice", owned),
            self.call("draftPictures.removeDevice", pictures),
        );
        for fault in [uploads, pictures].into_iter().filter_map(Result::err) {
            eprintln!("momo-core: a removed device's files stay: {}", fault.code);
        }
    }

    /// `device`'s window, made with its saved tabs the first time. The caller holds `registration`.
    async fn device_window(&self, device: &str) -> i64 {
        if let Some(win) = self.web.windows.relock().get(device).copied() {
            return win;
        }
        let layout = checked_layout(self.profile.clone(), device)
            .await
            .unwrap_or_default();
        let win = -1
            - self
                .web
                .made
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.push(
            "web.window",
            json!({"host":1,"win":win,"device":device}),
            None,
        );
        let cwd = layout["cwd"]
            .as_str()
            .map(PathBuf::from)
            .or_else(std::env::home_dir)
            .unwrap_or_default();
        if pool("setWindowCwd", json!({"win":win,"cwd":cwd,"register":true}))
            .await
            .ok()
            == Some(Value::Bool(true))
        {
            self.web.windows.relock().insert(device.to_owned(), win);
            if layout.is_object() {
                let _ = pool("restoreLayout", json!({"win":win,"layout":layout})).await;
            }
        }
        win
    }

    /// The tabs of every device still paired and not expired come back at launch, connected or not: an agent can close
    /// one, and an interrupted turn goes on in its own tab.
    async fn restore_devices(&self) {
        let _register = self.web.registration.lock().await;
        let devices = match crate::web::layouts::restorable(&self.profile) {
            Ok(devices) => devices,
            Err(fault) => {
                eprintln!("momo-core: paired tabs wait for their page: {}", fault.code);
                return;
            }
        };
        for device in devices {
            if self.scope.cancelled() {
                return;
            }
            self.device_window(&device).await;
        }
    }

    pub(super) fn resync(self: &Arc<Self>, pending: &mut JoinSet<()>, data: Value) {
        let svc = self.clone();
        pending.spawn(async move {
            let Some(device) = data["device"].as_str() else {
                return;
            };
            let _register = svc.web.registration.lock().await;
            if svc.scope.cancelled() {
                return;
            }
            let win = svc.device_window(device).await;
            let _ = pool("resnapshot", json!({"win":win})).await;
            svc.push("web.resynced", data, None);
        });
    }
}

/// A computer's folder picker lists real directories only. Do not pass web
/// picker options (files, package selection, limit) across the peer link.
async fn peer_directories(events: Events, params: &Value, cwd: &str, locale: &str) -> R<Value> {
    use crate::fs::path;
    let invalid = || Fault::invalid_params("Invalid fs.listDirs parameters");
    let fields = params.as_object().ok_or_else(invalid)?;
    let query = fields
        .get("query")
        .map(|value| {
            value
                .as_str()
                .filter(|s| s.encode_utf16().count() <= 255)
                .ok_or_else(invalid)
        })
        .transpose()?;
    let dir = match fields.get("path") {
        Some(value) if value != "" => value.as_str().ok_or_else(invalid)?.to_owned(),
        _ => std::env::home_dir()
            .ok_or_else(crate::fs::workspace::no_workspace)?
            .to_string_lossy()
            .into_owned(),
    };
    if !path::is_absolute(cfg!(windows), &dir) {
        return Err(Fault::new("not_absolute_path", "Not an absolute path"));
    }
    let dir = path::resolve(cfg!(windows), &dir, cwd);
    if params["forProject"] == true {
        crate::pool::check_project_folder(&dir, None).await?;
    }
    let listing = dispatch(
        "fs.listDirs",
        json!({"dir":dir,"query":query,"locale":locale}),
        events,
    )
    .await?;
    let entries = listing["names"]
        .as_array()
        .ok_or_else(invalid)?
        .iter()
        .map(|value| {
            let name = value.as_str().ok_or_else(invalid)?;
            Ok(json!({"name":name,"path":path::host_join(&[&dir,name])}))
        })
        .collect::<R<Vec<_>>>()?;
    let parent = path::dirname(cfg!(windows), &dir);
    Ok(
        json!({"path":dir,"parent":(parent != dir).then_some(parent),"entries":entries,"truncated":listing["truncated"]}),
    )
}

/// Rebuild the caller from the authenticated peer. Only the account channel
/// and its one argument can come from the wire. IPC selects the host's store.
fn account_call(peer: &str, params: &Value) -> R<Value> {
    let mut call = params
        .as_object()
        .and_then(crate::remote::devices::host_call::account_request)
        .ok_or_else(|| Fault::invalid_params("Invalid paired account operation"))?;
    call["caller"] =
        json!({"key":format!("paired-account:{peer}"),"deviceId":peer,"nativeWindow":false});
    call["dir"] = json!("invoke");
    Ok(call)
}

pub(super) fn peer_request(
    events: Events,
    id: String,
    peer: String,
    method: String,
    params: Value,
    wire: crate::remote::devices::routes::WireRequest,
) -> crate::server::Closing<'static, crate::remote::devices::routes::PeerReply> {
    Box::pin(async move {
        let svc = active()
            .filter(|svc| svc.events.same_output(&events))
            .ok_or_else(Fault::cancelled)?;
        let (rpc, args) = match method.as_str() {
            crate::remote::devices::host_view::MOBILE_WEB_LINK_METHOD => {
                return Ok(json!({"url":crate::tailscale::mobile_state()?["url"]}));
            }
            "host.homeRepo.read" | "host.homeRepo.manage" | "host.homeRepo.save" => {
                return svc
                    .peer_home_repo(peer, wire.link, method, params)
                    .await
                    .map_err(Into::into);
            }
            name if name.starts_with("host.bots.") => {
                return bots::request(events, peer, method, params, wire)
                    .await
                    .map_err(Into::into);
            }
            name if name.starts_with("sessions.") => {
                return sessions::request(events, peer, method, params)
                    .await
                    .map_err(Into::into);
            }
            name if name.starts_with("host.git.") => {
                return super::peer_services::git(name, params, &peer, wire.link)
                    .await
                    .map_err(Into::into);
            }
            "host.item.open" | "host.item.start" | "host.item.restart" | "host.item.command" => {
                require_item_peer(&peer, wire.link)?;
                return crate::pool::peer::request(events, id, peer, method, params, wire).await;
            }
            name if name.starts_with("host.item.") => {
                return svc
                    .managed(&peer, wire.link, name, params)
                    .await
                    .map_err(Into::into);
            }
            "host.artifacts.read" => {
                return svc
                    .artifact(&method, &peer, params, wire.link)
                    .await
                    .map_err(Into::into);
            }
            "host.modelSetup.run"
            | "host.modelSetup.status"
            | "host.modelSetup.abort"
            | "host.bench.abort"
            | "host.bench.run" => {
                return svc
                    .paired_run(&method, peer, params, wire)
                    .await
                    .map_err(Into::into);
            }
            "host.projects.command" => {
                return crate::routines::sidebar_projects::ipc_command(
                    svc.session_context(Some(peer)),
                    vec![params["request"].clone()],
                )
                .await?
                .ok_or_else(|| Fault::cancelled().into());
            }
            "host.accounts" => {
                return Ok(
                    svc.call("ipc.call", account_call(&peer, &params)?).await?["value"].take(),
                );
            }
            "host.botConnectors.import" => {
                return crate::routines::accounts::bot_connectors::accept(&svc.profile, &params)
                    .await
                    .map_err(Into::into);
            }
            "terminal.shells" => return crate::stock::terminal_shells().await.map_err(Into::into),
            name if name.starts_with("tab.")
                || name.starts_with("host.previewRelay.")
                || name.starts_with("host.portTunnel.")
                || name.starts_with("host.files.")
                || name.starts_with("host.fs.")
                || (name.starts_with("fs.") && name != "fs.listDirs")
                || matches!(
                    name,
                    "tabs.kept" | "terminal.request" | "host.signIn.callback"
                ) =>
            {
                if method == "tab.open"
                    && ["sessionPath", "sessionRef"].into_iter().any(|key| {
                        params[key].as_str().is_some_and(|session| {
                            svc.control()
                                .is_some_and(|ctl| ctl.paired_worker_session(session))
                        })
                    })
                {
                    return Err(
                        Fault::new("remote_blocked", "Use the managed worker protocol.").into(),
                    );
                }
                return crate::pool::peer::request(events, id, peer, method, params, wire).await;
            }
            "fs.listDirs" => {
                return peer_directories(
                    events,
                    &params,
                    svc.opts["cwd"].as_str().unwrap_or_default(),
                    svc.opts["locale"].as_str().unwrap_or_default(),
                )
                .await
                .map_err(Into::into);
            }
            "workspace.default" => (
                "fs.defaultWorkspace",
                json!({"home":momo_base::paths::momo_home(),"create":true}),
            ),
            "host.schedules.command" => {
                let mut request =
                    json!({"service":"desktop","origin":peer,"request":params["request"]});
                if matches!(
                    params["request"]["action"].as_str(),
                    Some("runNow" | "sampleCall" | "resend")
                ) {
                    let mut bytes = [0u8; 16];
                    crate::sys::random(&mut bytes).map_err(Fault::io)?;
                    request["reservationId"] = json!(
                        params["requestId"]
                            .as_str()
                            .map(str::to_owned)
                            .unwrap_or_else(|| crate::hex(&bytes))
                    );
                }
                ("schedules.command", request)
            }
            "host.schedules.create" => (
                "schedules.create",
                json!({"service":"desktop","origin":peer,"draft":params["draft"]}),
            ),
            "host.schedules.log" => (
                "schedules.log",
                json!({"service":"desktop","run":params["runId"]}),
            ),
            _ => {
                let rpc = match method.as_str() {
                    "host.memory.pull" => "memsync.servePull",
                    "host.memory.push" => "memsync.servePush",
                    "host.memory.conclusions.pull" => "memsync.serveConclusionPull",
                    "host.memory.conclusions.push" => "memsync.serveConclusionPush",
                    _ => return Err(Fault::invalid_params("Unknown peer operation").into()),
                };
                let server = crate::aimemory::service::ready_server(&events)
                    .map(|s| json!({"url":s.url,"dataDir":s.data_dir}));
                (
                    rpc,
                    json!({"self":id,"peer":peer,"params":params,"server":server}),
                )
            }
        };
        dispatch(rpc, args, events).await.map_err(Into::into)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn expiry_requires_all_local_owners_deleted_and_logs_only_totals() {
        use crate::web::uploads::{self, Limits, TTL_MS};
        let profile = tempfile::tempdir().unwrap();
        let store = uploads::open(profile.path());
        let now = crate::clock::now_ms() as i64;
        let upload = store
            .store(
                now,
                Limits::default(),
                "private-device",
                "private-name.txt",
                b"secret".to_vec(),
            )
            .await
            .ok()
            .unwrap();
        let deleted = [json!({"path":"one"}), json!({"path":"two"})];
        for session in ["one", "two"] {
            let missing = store
                .for_turn(
                    vec![upload.path.clone()],
                    vec![],
                    "omp",
                    Some(session.to_owned()),
                )
                .await
                .unwrap();
            assert!(missing.is_empty());
        }
        let later = now + TTL_MS + 60_000;
        for keys in [
            deleted_owners(&deleted, &Value::Null),
            deleted_owners(&deleted, &json!(["two"])),
            deleted_owners(&deleted[..1], &json!([])),
            deleted_owners(
                &[
                    deleted[0].clone(),
                    json!({"path":"two","device":"elsewhere"}),
                ],
                &json!([]),
            ),
            deleted_owners(
                &[deleted[0].clone(), json!({"path":"two","handoff":{}})],
                &json!([]),
            ),
            deleted_owners(
                &[
                    deleted[0].clone(),
                    json!({"path":"two","backend":{"kind":"provider_cli","provider":"codex"}}),
                ],
                &json!([]),
            ),
        ] {
            assert_eq!(store.sweep_deleted(later, TTL_MS, keys).await.count, 0);
            assert!(Path::new(&upload.path).exists());
        }
        let keys = deleted_owners(&deleted, &json!([]));
        let removed = store.sweep_deleted(later, TTL_MS, keys.clone()).await;
        assert!(!Path::new(&upload.path).exists());
        assert_eq!(store.sweep_deleted(later, TTL_MS, keys).await.count, 0);
        let report = upload_report(later, &removed);
        assert_eq!(
            report["details"],
            json!({"at":later, "count":1, "bytes":6, "reason":"expired_deleted_sessions"})
        );
        let (file, context) = runtime_log(profile.path(), &json!({}));
        crate::logs::runtime::append(&file, &report, &context);
        let line: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
        assert_eq!(line["details"], report["details"]);
        for sensitive in ["private", "secret", "web-uploads", "one", "two"] {
            assert!(!line.to_string().contains(sensitive));
        }
    }

    #[tokio::test]
    async fn a_removed_phone_leaves_no_files_behind() {
        let _registry = crate::server::registry();
        let profile = tempfile::tempdir().unwrap();
        let (frames, _rx) = mpsc::unbounded_channel();
        let events = Events::new(&frames);
        let svc = Services::new(events, profile.path().to_owned(), json!({}), &frames);
        let user = json!(profile.path());
        let id = "0f8fad5b-d9cb-469f-a165-70867728950e";
        let root = profile.path().join("draft-pictures");
        for device in ["gone", "kept"] {
            svc.call(
                "draftPictures.put",
                json!({"root":root,"owner":device,"id":id,"content":{"type":"image","data":"aGk=","mimeType":"image/png"}}),
            )
            .await
            .unwrap();
            dispatch_bin(
                "web.uploads.store",
                json!({"userData":user,"deviceId":device,"name":"a.txt"}),
                Some(b"hi".to_vec()),
                svc.events.clone(),
            )
            .await
            .unwrap();
        }
        let left = async |device: &str| {
            let picture = svc
                .call(
                    "draftPictures.read",
                    json!({"root":root,"owner":device,"id":id}),
                )
                .await
                .unwrap();
            let uploaded = std::fs::read_dir(profile.path().join("web-uploads").join(device));
            (!picture["data"].is_null(), uploaded.is_ok())
        };
        assert_eq!(left("gone").await, (true, true));
        svc.device_removed("").await;
        svc.device_removed("gone").await;
        assert_eq!(left("gone").await, (false, false));
        assert_eq!(left("kept").await, (true, true));
    }

    #[tokio::test]
    async fn a_quit_never_tells_a_reconnecting_page_that_its_account_is_refused() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        // The service_logs tests also stop the process-wide listener and mobile service.
        let _lock = crate::ipc::TEST_LOCK.lock().await;
        let _registry = crate::server::registry();
        let profile = tempfile::tempdir().unwrap();
        std::fs::write(
            profile.path().join("prefs.json"),
            r#"{"mobileWeb":{"enabled":false,"allowedUsers":["me@example.com"]}}"#,
        )
        .unwrap();
        let (frames, _rx) = mpsc::unbounded_channel();
        let svc = Services::new(
            Events::new(&frames),
            profile.path().to_owned(),
            json!({"platform":"darwin"}),
            &frames,
        );
        svc.call(
            "web.settings.open",
            json!({"host":1,"userData":profile.path(),"presets":config()["presets"]}),
        )
        .await
        .unwrap();
        svc.call("mobileWeb.start", svc.mobile_params())
            .await
            .unwrap();
        let secret = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQ";
        let started = svc
            .call(
                "web.start",
                json!({"host":1,"userData":profile.path(),"nativeAccess":true,"port":0,"staticRoot":null,
                    "buildMeta":config()["buildMeta"],"router":config(),"address":{"host":"phone.tail1234.ts.net",
                    "publicPort":443,"secure":true,"servePrefix":secret,"pendingPrefix":null,"allowedUsers":[]}}),
            )
            .await
            .unwrap();
        // Tailscale serve keeps its connections to the listener, so a page's next request arrives on an open one.
        let port = u16::try_from(started["port"].as_u64().unwrap()).unwrap();
        let mut serve = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        let request = format!(
            "POST /{secret}/api/session HTTP/1.1\r\nhost: phone.tail1234.ts.net\r\n\
             origin: https://phone.tail1234.ts.net\r\ntailscale-user-login: me@example.com\r\n\
             x-forwarded-for: 100.64.0.9\r\ncontent-type: application/json\r\ncontent-length: 2\r\n\r\n{{}}"
        );
        let mut ask = async || {
            serve.write_all(request.as_bytes()).await.ok()?;
            let mut answer = vec![0; 4096];
            let read = serve.read(&mut answer).await.ok()?;
            let answer = String::from_utf8_lossy(&answer[..read]).into_owned();
            answer.split(' ').nth(1).map(str::to_owned)
        };
        // This page has no pairing, so the account check passed when the answer is 401.
        assert_eq!(ask().await.as_deref(), Some("401"));

        svc.scope.cancel();
        let asked = async {
            let mut answers = Vec::new();
            while let Some(answer) = ask().await {
                answers.push(answer);
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            answers
        };
        let ((), answers) = tokio::join!(svc.stop_web(), asked);
        assert!(!answers.is_empty());
        assert!(answers.iter().all(|status| status != "403"), "{answers:?}");
    }

    #[tokio::test]
    async fn computer_picker_returns_only_matching_folders_with_their_host_paths() {
        let _registry = crate::server::registry();
        let (frames, _rx) = mpsc::unbounded_channel();
        let events = Events::new(&frames);
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("parent");
        std::fs::create_dir_all(dir.join("Project")).unwrap();
        std::fs::create_dir(dir.join(".project")).unwrap();
        std::fs::create_dir(dir.join("Elsewhere")).unwrap();
        std::fs::write(dir.join("project.json"), b"{}").unwrap();
        let request = json!({"path":dir,"query":"PROJ","web":{"files":true,"limit":10}});
        let listing = peer_directories(events.clone(), &request, "", "en")
            .await
            .unwrap();
        assert_eq!(
            listing,
            json!({
                "path":dir,"parent":tmp.path(),"truncated":false,
                "entries":[{"name":"Project","path":dir.join("Project")}]
            })
        );
        for invalid in [
            json!({"path":"relative"}),
            json!({"path":1}),
            json!({"path":dir,"query":"x".repeat(256)}),
        ] {
            assert!(
                peer_directories(events.clone(), &invalid, "", "en")
                    .await
                    .is_err()
            );
        }
    }

    #[test]
    fn paired_host_accounts_filters_operations_and_uses_only_the_authenticated_caller() {
        let call = account_call("paired", &json!({
            "channel":"accounts:list", "args":[], "caller":{"nativeWindow":true, "deviceId":"other"},
            "userData":"other", "dir":"send"
        })).unwrap();
        assert_eq!(
            call,
            json!({
                "channel":"accounts:list","args":[], "dir":"invoke",
                "caller":{"key":"paired-account:paired","deviceId":"paired","nativeWindow":false}
            })
        );
        for refused in [
            json!({"channel":"tabs:set-selection","args":[]}),
            json!({"channel":"accounts:update","args":[{"customBaseUrl":"other"}]}),
            json!({"channel":"accounts:list","args":[1,2]}),
            json!({"channel":"remote:accounts","args":[]}),
        ] {
            assert!(account_call("paired", &refused).is_err());
        }
    }

    #[test]
    fn packaged_config_deserializes_as_the_listener_policy() {
        let _: crate::web::router::Config =
            serde_json::from_value(super::config().clone()).unwrap();
    }
}
