//! Application updates have one owner on the hub thread. Checks can suspend for I/O. The
//! scheduler, install admission and all status changes run to completion on that thread.
mod check;
mod scheduler;
#[cfg(test)]
mod scheduler_tests;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json, value::RawValue};
use tokio::sync::oneshot;

use crate::clock;
use crate::hub::{self, Kind, Out, Outcome};
use crate::server::Fault;
use scheduler::{Decision, Facts, MINUTE, Scheduler};

pub const KIND: Kind = Kind {
    name: "appUpdate",
    open,
    call,
    close,
};
thread_local! {
    static LIVE: RefCell<HashMap<u64, Rc<App>>> = RefCell::default();
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Options {
    version: String,
    #[serde(default)]
    check_enabled: bool,
    mode: String,
    user_data: PathBuf,
    countdown_ms: Option<u64>,
    max_wait_ms: Option<u64>,
    #[serde(default)]
    manual: bool,
    #[serde(default)]
    windows: Vec<i64>,
}

struct App {
    out: Out,
    opts: Options,
    status: RefCell<Value>,
    scheduler: RefCell<Scheduler>,
    facts: RefCell<Facts>,
    windows: RefCell<Vec<i64>>,
    held: RefCell<Option<String>>,
    offer: RefCell<Option<Value>>,
    token: RefCell<Option<String>>,
    checking: Cell<bool>,
    asked: Cell<bool>,
    local_busy: Cell<bool>,
    waiters: RefCell<Vec<oneshot::Sender<Value>>>,
}

impl App {
    fn log(&self, area: &str, details: &Value) {
        self.out
            .push(&json!({"k":"log","area":area,"details":details}));
    }

    fn status(&self) -> Value {
        self.status.borrow().clone()
    }

    fn publish(&self, mut status: Value) {
        if status["state"] == "downloaded" {
            status.as_object_mut().unwrap().remove("restartAt");
            if status["installing"] != true
                && let Some(at) = self.scheduler.borrow().restart_at
            {
                status["restartAt"] = at.into();
            }
        }
        *self.status.borrow_mut() = status.clone();
        let mut windows = self.windows.borrow().clone();
        windows.extend(crate::web::router::paired_windows());
        crate::pages::send(&windows, "updater:status", &status);
        self.out.push(&json!({"k":"status","status":status}));
    }

    fn held(&self, status: &Value) -> bool {
        status["state"] == "downloaded"
            && status["installing"] != true
            && self
                .held
                .borrow()
                .as_deref()
                .is_some_and(|v| status["version"] == v)
    }

    fn tick(&self, now: u64, injected: Option<Facts>) {
        let status = self.status();
        if status["installing"] == true {
            return;
        }
        let mut f = injected.unwrap_or_else(|| {
            let mut facts = self.facts.borrow().clone();
            let prefs = self.opts.user_data.join("prefs.json");
            let enabled = |key| {
                crate::prefs::get(&prefs.to_string_lossy(), key)
                    .ok()
                    .flatten()
                    != Some(Value::Bool(false))
            };
            facts.enabled = enabled("appAutoUpdate");
            facts.resumes = enabled("resumeInterrupted");
            facts.opening |= now < facts.opening_until;
            facts.idle_ms = crate::sys::system_idle_ms();
            let (busy, asking, compacting) = crate::pool::app_update_work();
            facts.asking |= asking;
            facts.compacting |= compacting;
            facts.busy |= busy;
            facts
        });
        f.installable = status["state"] == "downloaded"
            && status["local"] != true
            && status["mode"] != "manual";
        f.start_failed_before = self.held(&status);
        if f.installable
            && status["installing"] != true
            && !f.start_failed_before
            && self.held.borrow().is_some()
        {
            self.held.replace(None);
            self.out.push(&json!({"k":"clearFailure"}));
        }
        let prior = self.scheduler.borrow().restart_at;
        let d = self.scheduler.borrow_mut().tick(
            now,
            &f,
            self.opts.countdown_ms.unwrap_or(MINUTE),
            self.opts.max_wait_ms.unwrap_or(30 * MINUTE),
        );
        self.decided(prior, d);
    }

    fn decided(&self, prior: Option<u64>, d: Decision) {
        for log in d.logs {
            self.log("scheduler", &log);
        }
        if d.install {
            self.begin("auto");
        } else if prior != self.scheduler.borrow().restart_at {
            self.publish(self.status());
        }
    }

    fn begin(&self, trigger: &str) -> bool {
        let mut s = self.status();
        if s["state"] != "downloaded"
            || s["installing"] == true
            || s["mode"] == "manual"
            || (trigger != "user click" && (self.held(&s) || s["local"] == true))
        {
            return false;
        }
        let mut logs = Vec::new();
        self.scheduler
            .borrow_mut()
            .install_started(trigger, &mut logs);
        for log in logs {
            self.log("scheduler", &log);
        }
        s["installing"] = true.into();
        self.publish(s);
        self.out.push(&json!({"k":"install","trigger":trigger}));
        true
    }

    async fn apply(&self, device: bool) -> Result<Value, Fault> {
        let before = self.status();
        if before["state"] != "downloaded"
            || before["installing"] == true
            || (device && before["local"] == true)
        {
            return Ok(Value::Null);
        }
        if before["mode"] == "manual" {
            let answer = self.out.ask_later("openImage", &Value::Null).await?;
            if answer.is_object() {
                self.publish(answer);
            }
        } else if device || self.out.ask_later("confirm", &Value::Null).await? == true {
            let current = self.status();
            if current["version"] == before["version"] && current["local"] == before["local"] {
                self.begin("user click");
            }
        }
        Ok(Value::Null)
    }

    fn start_timers(app: &Rc<Self>) {
        let weak = Rc::downgrade(app);
        hub::spawn(async move {
            loop {
                clock::sleep(Duration::from_secs(1)).await;
                let Some(app) = weak.upgrade().filter(|app| app.out.open()) else {
                    break;
                };
                app.tick(clock::now_ms(), None);
            }
        });
        let weak = Rc::downgrade(app);
        hub::spawn(async move {
            clock::sleep(Duration::from_secs(3)).await;
            loop {
                let Some(app) = weak.upgrade().filter(|app| app.out.open()) else {
                    break;
                };
                app.check(false);
                drop(app);
                clock::sleep(Duration::from_secs(300)).await;
            }
        });
    }
}

fn open(id: u64, opts: &RawValue, out: Out) -> Result<(), Fault> {
    let opts: Options = hub::params(opts)?;
    let held = std::fs::read(opts.user_data.join("update-start-failed.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .filter(|v| v["at"].is_number())
        .and_then(|v| v["version"].as_str().map(str::to_owned));
    let app = Rc::new(App {
        out,
        windows: opts.windows.clone().into(),
        opts,
        status: json!({"state":"idle"}).into(),
        scheduler: RefCell::default(),
        facts: RefCell::default(),
        held: held.into(),
        offer: RefCell::default(),
        token: RefCell::default(),
        checking: Cell::default(),
        asked: Cell::default(),
        local_busy: Cell::default(),
        waiters: RefCell::default(),
    });
    LIVE.with(|live| live.borrow_mut().insert(id, app.clone()));
    if !app.opts.manual {
        App::start_timers(&app);
    }
    Ok(())
}

fn close(id: u64) {
    LIVE.with(|live| live.borrow_mut().remove(&id));
}

fn call(id: u64, method: &str, params: &RawValue) -> Outcome {
    let Some(app) = LIVE.with(|live| live.borrow().get(&id).cloned()) else {
        return Outcome::fault("closed", "The app updater closed");
    };
    let p: Value = match hub::params(params) {
        Ok(p) => p,
        Err(e) => return Outcome::Now(Err(e)),
    };
    let now = if app.opts.manual {
        p["now"].as_u64().unwrap_or_else(clock::now_ms)
    } else {
        clock::now_ms()
    };
    match method {
        "credential" => Outcome::Later(Box::pin(async move {
            let (token, source) = app.credential().await?;
            Ok(json!({"token":token,"source":source}))
        })),
        "installMode" => Outcome::ok(&app.opts.mode),
        "status" => Outcome::ok(&app.status()),
        "check" => app.check(p["manual"] != false),
        "joinCheck" => app.join_check(),
        "download" => app.download(true),
        "postpone" => {
            let prior = app.scheduler.borrow().restart_at;
            let d = app.scheduler.borrow_mut().postpone(now);
            app.decided(prior, d);
            Outcome::done()
        }
        "apply" => Outcome::Later(Box::pin(
            async move { app.apply(p["device"] == true).await },
        )),
        "begin" => Outcome::ok(&app.begin(p["trigger"].as_str().unwrap_or("user click"))),
        "tick" => {
            let injected = app
                .opts
                .manual
                .then(|| serde_json::from_value::<Facts>(p["facts"].clone()).ok())
                .flatten();
            app.tick(now, injected);
            Outcome::done()
        }
        "facts" => {
            if let Ok(facts) = serde_json::from_value(p.clone()) {
                app.facts.replace(facts);
            }
            if let Ok(windows) = serde_json::from_value(p["windows"].clone()) {
                app.windows.replace(windows);
            }
            Outcome::done()
        }
        "localBusy" => {
            app.local_busy.set(p["busy"] == true);
            Outcome::done()
        }
        "held" => {
            app.held.replace(p["version"].as_str().map(str::to_owned));
            Outcome::done()
        }
        "stage" => {
            app.offer.replace(None);
            app.publish(p);
            Outcome::done()
        }
        "progress" => {
            let mut s = app.status();
            if s["state"] == "downloading" && s["version"] == p["version"] {
                s["percent"] = p["percent"].clone();
                app.publish(s);
            }
            Outcome::done()
        }
        _ => Outcome::fault(
            "unknown_method",
            format!("Unknown appUpdate method {method}"),
        ),
    }
}

/// Page calls use the same hub queue as the tray, remote computers and timer. Before setup opens
/// the instance, the startup port holds the call until the first window is ready.
pub(crate) async fn page_call(method: &'static str, params: Value) -> Result<Option<Value>, Fault> {
    let (tx, rx) = oneshot::channel();
    hub::post(move || {
        let id = LIVE.with(|live| live.borrow().keys().max().copied());
        let Some(id) = id else {
            let _ = tx.send(Ok(None));
            return;
        };
        let raw = RawValue::from_string(params.to_string()).expect("JSON value");
        match call(id, method, &raw) {
            Outcome::Now(answer) => {
                let _ = tx.send(answer.map(Some));
            }
            Outcome::Later(future) => hub::spawn(async move {
                let _ = tx.send(future.await.map(Some));
            }),
        }
    });
    rx.await
        .map_err(|_| Fault::new("closed", "The update hub ended before answering"))?
}
