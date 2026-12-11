//! One GitHub connection card. Only the current attempt may advance the flow after an await.
//! The core finds gh and git, builds their runners and the sign-in's environment, installs gh through setup and pushes
//! the card's state to every desktop window (`github-auth:state`) itself (`natives`); main's port only opens the
//! sign-in's terminal in its stock helper (`spawn`, `read`, `enter`, `kill`). A port opened with `mainTools` (the
//! tests' fakes) also answers `tools`, `resolveGh`, `installGh` and hears `changed` and `cancelGhInstall`.
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};

use futures_util::FutureExt;
use serde::Deserialize;
use serde_json::{Value, json};

use super::natives;
use super::transcript::Transcript;
use crate::ports::Port;
use crate::relock::Relock;
use crate::server::{Events, Fault};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Config {
    pub port: u64,
    install: bool,
    login_timeout_ms: Option<u64>,
    repo: String,
    /// Main answers the tools, the gh lookup and the install, and hears the state (the tests' fake gh and git).
    #[serde(default)]
    pub main_tools: bool,
}

/// `IPC_EVENTS.GITHUB_AUTH_STATE` (`src/shared/ipc-types.ts`).
const STATE_CHANNEL: &str = "github-auth:state";

static SERVICES: LazyLock<Mutex<HashMap<u64, Arc<Service>>>> = LazyLock::new(Default::default);

pub(super) fn connect(events: &Events, config: Config) -> Result<Arc<Service>, Fault> {
    let mut services = SERVICES.relock();
    if let Some(s) = services.get(&config.port)
        && s.port.serves(events)
    {
        return Ok(s.clone());
    }
    let port = Port::open(events, config.port, Value::Null)?;
    let s = Arc::new(Service {
        port,
        cancel_install: OnceLock::new(),
        config,
        check: Default::default(),
        inner: Mutex::new(Inner {
            next: 0,
            login: None,
            state: json!({
                "status":null,"checking":false,"flow":null,"identity":null,
                "identityFilled":[],"busy":null,"error":null
            }),
        }),
    });
    services.insert(s.config.port, s.clone());
    let opened = s.clone();
    tokio::spawn(async move {
        opened.port.until_closed().await;
        let mut services = SERVICES.relock();
        if services
            .get(&opened.config.port)
            .is_some_and(|s| Arc::ptr_eq(s, &opened))
        {
            services.remove(&opened.config.port);
        }
    });
    Ok(s)
}

struct Login {
    id: u64,
    project: bool,
    terminal: Option<u64>,
    transcript: Transcript,
}

struct Inner {
    next: u64,
    login: Option<Login>,
    state: Value,
}

pub(super) struct Service {
    pub(super) config: Config,
    pub(super) cancel_install: OnceLock<fn()>,
    pub(super) port: Arc<Port<Value>>,
    pub(super) check: tokio::sync::Mutex<Option<Instant>>,
    inner: Mutex<Inner>,
}

impl Service {
    pub(super) fn state(&self) -> Value {
        self.inner.relock().state.clone()
    }

    pub(super) fn change(&self, apply: impl FnOnce(&mut Value)) {
        let mut inner = self.inner.relock();
        apply(&mut inner.state);
        self.changed(&inner.state);
    }

    /// Every desktop window hears the card's new state (`IPC_EVENTS.GITHUB_AUTH_STATE`); main's fakes hear it instead.
    fn changed(&self, state: &Value) {
        if self.config.main_tools {
            self.port.tell("changed", state);
        } else {
            crate::ipc::pages::broadcast(STATE_CHANNEL, state.clone());
        }
    }

    async fn resolve_gh(&self) -> Result<Option<String>, Fault> {
        if self.config.main_tools {
            Ok(self.port.ask::<Option<String>, _>("resolveGh", &()).await?)
        } else {
            Ok(natives::find_gh().await)
        }
    }

    pub(super) fn patch(&self, patch: Value) {
        self.change(|state| {
            if let Value::Object(patch) = patch {
                state.as_object_mut().unwrap().extend(patch);
            }
        });
    }

    pub(super) fn clear_finished_flow(&self) {
        let mut inner = self.inner.relock();
        if inner.login.is_none() {
            inner.state["flow"] = Value::Null;
            inner.state["identityFilled"] = json!([]);
            self.changed(&inner.state);
        }
    }

    fn flow(&self, inner: &mut Inner, flow: Value) {
        inner.state["flow"] = flow;
        self.changed(&inner.state);
    }

    fn retire(&self, inner: &mut Inner) {
        if let Some(login) = inner.login.take() {
            if inner.state["flow"]["state"] == "installing" {
                if let Some(cancel) = self.cancel_install.get() {
                    cancel();
                } else {
                    self.port.tell("cancelGhInstall", &());
                }
            }
            if let Some(terminal) = login.terminal {
                self.port.tell("kill", &terminal);
            }
        }
    }

    pub(super) fn cancel(&self) {
        let mut inner = self.inner.relock();
        if inner.login.is_some() {
            self.retire(&mut inner);
            self.flow(&mut inner, Value::Null);
        }
    }

    fn active(inner: &Inner, id: u64) -> bool {
        inner.login.as_ref().is_some_and(|login| login.id == id)
    }

    fn fail(&self, id: u64, reason: &str, detail: Option<String>) {
        let mut inner = self.inner.relock();
        if !Self::active(&inner, id) {
            return;
        }
        // A finished install no longer needs cancellation.
        let mut flow = json!({"state":"failed","reason":reason});
        if let Some(detail) = detail.filter(|s| !s.is_empty()) {
            flow["detail"] = json!(detail);
        }
        self.flow(&mut inner, flow);
        self.retire(&mut inner);
    }

    async fn start(self: &Arc<Self>, project: bool) {
        let id = {
            let mut inner = self.inner.relock();
            if inner.state["flow"]["state"] == "installing" {
                return;
            }
            self.retire(&mut inner);
            inner.next += 1;
            let id = inner.next;
            inner.login = Some(Login {
                id,
                project,
                terminal: None,
                transcript: Default::default(),
            });
            inner.state["identityFilled"] = json!([]);
            inner.state["error"] = Value::Null;
            self.flow(&mut inner, json!({"state":"starting"}));
            id
        };
        match self.resolve_gh().await {
            Ok(Some(gh)) => self.launch(id, gh).await,
            Ok(None) if self.config.install => self.install(id),
            Ok(None) => self.fail(id, "gh_missing", None),
            Err(e) => self.fail(id, "spawn_failed", Some(e.message)),
        }
    }

    fn install(self: &Arc<Self>, id: u64) {
        let mut inner = self.inner.relock();
        if !Self::active(&inner, id) {
            return;
        }
        self.flow(&mut inner, json!({"state":"installing"}));
        let owner = self.clone();
        let mut install = Box::pin(async move {
            if owner.config.main_tools {
                Ok(owner.port.ask::<String, _>("installGh", &()).await?)
            } else {
                natives::install_gh().await
            }
        });
        // Queue setup before releasing the lock: a cancel or retry must reach main after the install.
        let ready = install.as_mut().now_or_never();
        let service = self.clone();
        tokio::spawn(async move {
            let result = match ready {
                Some(result) => result,
                None => install.await,
            };
            if !Self::active(&service.inner.relock(), id) {
                return;
            }
            let gh = service.resolve_gh().await;
            match gh {
                Ok(Some(gh)) => {
                    {
                        let mut inner = service.inner.relock();
                        if !Self::active(&inner, id) {
                            return;
                        }
                        service.flow(&mut inner, json!({"state":"starting"}));
                    }
                    let refresh = service.clone();
                    tokio::spawn(async move { refresh.refresh(true).await });
                    service.launch(id, gh).await;
                }
                Ok(None) => {
                    let attempted = result.as_ref().map_or(true, |phase| {
                        matches!(phase.as_str(), "failed" | "cancelled")
                    });
                    service.fail(
                        id,
                        if attempted {
                            "gh_install_failed"
                        } else {
                            "gh_missing"
                        },
                        result.err().map(|e| e.message),
                    );
                }
                Err(e) => service.fail(id, "gh_install_failed", Some(e.message)),
            }
        });
    }

    async fn launch(self: &Arc<Self>, id: u64, gh: String) {
        let project = {
            let inner = self.inner.relock();
            let Some(login) = inner.login.as_ref().filter(|l| l.id == id) else {
                return;
            };
            login.project
        };
        let args: &[&str] = if project {
            &[
                "auth",
                "refresh",
                "--hostname",
                "github.com",
                "--scopes",
                "read:project,project",
            ]
        } else {
            &[
                "auth",
                "login",
                "--hostname",
                "github.com",
                "--git-protocol",
                "https",
                "--web",
            ]
        };
        // The terminal's environment and folder are the core's; main's fakes bring their own.
        let spawn = if self.config.main_tools {
            json!({"gh":gh,"args":args})
        } else {
            json!({"gh":gh,"args":args,"env":natives::login_env().await,"cwd":natives::home()})
        };
        let terminal = match self.port.ask::<u64, _>("spawn", &spawn).await {
            Ok(handle) => handle,
            Err(e) => {
                self.fail(id, "spawn_failed", Some(e.message));
                return;
            }
        };
        {
            let mut inner = self.inner.relock();
            let Some(login) = inner.login.as_mut().filter(|l| l.id == id) else {
                self.port.tell("kill", &terminal);
                return;
            };
            login.terminal = Some(terminal);
        }
        let service = self.clone();
        tokio::spawn(async move {
            let timeout = Duration::from_millis(service.config.login_timeout_ms.unwrap_or(600_000));
            match tokio::time::timeout(timeout, service.pump(id, terminal)).await {
                Err(_) => service.fail(id, "timeout", None),
                Ok(true) => {
                    service.refresh(true).await;
                    {
                        let mut inner = service.inner.relock();
                        if !Self::active(&inner, id) {
                            return;
                        }
                        inner.login = None;
                        let flow = if inner.state["status"]["authenticated"] == true {
                            json!({"state":"success", "login":inner.state["status"]["login"]})
                        } else {
                            service.flow(
                                &mut inner,
                                json!({"state":"failed","reason":"not_signed_in"}),
                            );
                            return;
                        };
                        service.flow(&mut inner, flow);
                    }
                    service.fill_identity().await;
                }
                Ok(false) => {}
            }
        });
    }

    // Returns true only for the current terminal's successful exit.
    async fn pump(&self, id: u64, terminal: u64) -> bool {
        loop {
            let chunk = match self.port.ask::<Value, _>("read", &terminal).await {
                Ok(chunk) => chunk,
                Err(e) => {
                    self.fail(id, "exited", Some(e.message));
                    return false;
                }
            };
            let mut inner = self.inner.relock();
            let Some(login) = inner.login.as_mut().filter(|l| l.id == id) else {
                return false;
            };
            let update = login
                .transcript
                .push(chunk["data"].as_str().unwrap_or_default());
            for _ in 0..update.enters {
                self.port.tell("enter", &terminal);
            }
            if let Some((code, url)) = update.code {
                self.flow(
                    &mut inner,
                    json!({"state":"code","code":code,"url":url,"opened":false}),
                );
            }
            if chunk["exited"] == true {
                let login = inner.login.as_mut().unwrap();
                login.terminal = None;
                if chunk["exitCode"] == 0 {
                    return true;
                }
                let detail = chunk["error"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .or_else(|| Some(login.transcript.tail()).filter(|s| !s.is_empty()))
                    .unwrap_or_else(|| {
                        format!(
                            "gh exited with code {}",
                            chunk["exitCode"]
                                .as_i64()
                                .map_or_else(|| "?".into(), |n| n.to_string())
                        )
                    });
                inner.login = None;
                self.flow(
                    &mut inner,
                    json!({"state":"failed","reason":"exited","detail":detail}),
                );
                return false;
            }
        }
    }

    fn open(&self) {
        let mut inner = self.inner.relock();
        if inner.state["flow"]["state"] == "code"
            && let Some(login) = &mut inner.login
        {
            if login.transcript.open()
                && let Some(terminal) = login.terminal
            {
                self.port.tell("enter", &terminal);
            }
            inner.state["flow"]["opened"] = json!(true);
            self.changed(&inner.state);
        }
    }

    pub(super) async fn action(
        self: &Arc<Self>,
        method: &str,
        args: Value,
    ) -> Result<Value, Fault> {
        match method {
            "refresh" => self.refresh(args["force"] == true).await,
            "startLogin" => self.start(args["scopes"] == "project").await,
            "openLogin" => self.open(),
            "cancelLogin" => self.cancel(),
            "logout" => self.logout().await,
            "switchAccount" => self.switch_account(args.get("login")).await,
            "fillIdentity" => self.fill_identity().await,
            "productStar" => {
                return self
                    .product_star(args["star"] == true, &self.config.repo)
                    .await;
            }
            _ => return Err(Fault::invalid_params("Unknown GitHub sign-in action")),
        }
        Ok(self.state())
    }
}
