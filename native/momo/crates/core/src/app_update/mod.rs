//! Application updates have one owner on the hub thread. Checks can suspend for I/O. The
//! scheduler, install admission and all status changes run to completion on that thread.
mod background_work;
pub(crate) mod cache;
mod cache_lock;
mod check;
mod desktop;
pub(crate) use desktop::{close_desktop, desktop_progress, open_desktop};
mod local;
mod scheduler;
#[cfg(test)]
mod scheduler_tests;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::LazyLock;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json, value::RawValue};
use tokio::sync::{oneshot, watch};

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
// A page can ask while the shell is still restoring windows. Subscribe before sampling to avoid a lost wakeup.
static OWNER: LazyLock<watch::Sender<Option<u64>>> = LazyLock::new(|| watch::channel(None).0);
thread_local! {
    static LIVE: RefCell<HashMap<u64, Rc<App>>> = RefCell::default();
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Options {
    desktop: Option<Value>,
    local: Option<Value>,
    version: String,
    #[serde(default)]
    check_enabled: bool,
    mode: String,
    user_data: PathBuf,
    own_format: Option<u64>,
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
    local: RefCell<local::LocalBuild>,
    stop_pruning: watch::Sender<bool>,
    waiters: RefCell<Vec<oneshot::Sender<Value>>>,
    /// When the status last published said no update is out (`now_ms`), else `None`: the tray's "up to date" item
    /// (`appUpdate.tray`; was main's `notAvailableAt` beside `serveTray`).
    not_available_at: Cell<Option<u64>>,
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
        self.not_available_at
            .set(not_available_since(&status, clock::now_ms()));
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
        let installable = status["state"] == "downloaded"
            && status["local"] != true
            && status["mode"] != "manual";
        let mut f = injected.unwrap_or_else(|| {
            if !installable && self.scheduler.borrow().restart_at.is_none() {
                return Facts::default();
            }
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
        f.installable = installable;
        f.start_failed_before = self.held(&status);
        if f.installable
            && status["installing"] != true
            && !f.start_failed_before
            && self.held.borrow().is_some()
        {
            self.held.replace(None);
            if let Err(error) =
                std::fs::remove_file(self.opts.user_data.join("update-start-failed.json"))
                && error.kind() != std::io::ErrorKind::NotFound
            {
                self.log(
                    "swap",
                    &json!({"event":"start-failure-not-cleared","reason":error.kind().to_string()}),
                );
            }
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
        if self.local_busy.get()
            || s["state"] != "downloaded"
            || s["installing"] == true
            || s["mode"] == "manual"
        {
            return false;
        }
        let held = self.held(&s);
        if trigger != "user click" && (held || s["local"] == true) {
            if trigger == "quit" && s["mode"] == "relaunch" {
                self.log("swap",&json!({"event":"skipped","reason":if held {"start failed before"} else {"local build"},"version":s["version"]}));
            }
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
        self.out
            .push(&json!({"k":"install","trigger":trigger,"retryFailed":held}));
        true
    }

    async fn apply(&self, device: bool) -> Result<Value, Fault> {
        let before = self.status();
        if self.local_busy.get()
            || before["state"] != "downloaded"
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
                if app.opts.desktop.is_some() && !desktop::before_tick(&app).await {
                    continue;
                }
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
                if app.opts.desktop.is_none() || app.opts.check_enabled {
                    app.check(false);
                }
                drop(app);
                clock::sleep(Duration::from_secs(300)).await;
            }
        });
    }
}

fn held_version(profile: &std::path::Path) -> Option<String> {
    std::fs::read(profile.join("update-start-failed.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .filter(|v| v["at"].is_number())
        .and_then(|v| v["version"].as_str().map(str::to_owned))
}

fn open(id: u64, opts: &RawValue, out: Out) -> Result<(), Fault> {
    let opts: Options = hub::params(opts)?;
    let held = held_version(&opts.user_data);
    let local_snapshot = opts.local.clone().unwrap_or_default();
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
        local: RefCell::new(local::LocalBuild::restore(local_snapshot)),
        stop_pruning: watch::channel(false).0,
        waiters: RefCell::default(),
        not_available_at: Cell::default(),
    });
    LIVE.with(|live| live.borrow_mut().insert(id, app.clone()));
    OWNER.send_replace(Some(id));
    if !app.opts.manual {
        App::start_timers(&app);
    }
    Ok(())
}

fn close(id: u64) {
    LIVE.with(|live| {
        let mut live = live.borrow_mut();
        if let Some(app) = live.remove(&id) {
            app.stop_pruning.send_replace(true);
        }
        OWNER.send_replace(live.keys().max().copied());
    });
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
        "authInfo" | "authClear" | "authSave" | "authTest" => {
            let method = method.to_owned();
            Outcome::Later(Box::pin(async move { app.auth(&method, &p).await }))
        }
        "credential" if app.opts.manual => Outcome::Later(Box::pin(async move {
            let (token, source) = app.credential().await?;
            Ok(json!({"token":token,"source":source}))
        })),
        "installMode" => Outcome::ok(&app.opts.mode),
        "version" => Outcome::ok(&app.opts.version),
        "status" => Outcome::ok(&app.status()),
        "tray" => Outcome::ok(&tray_answer(app.status(), app.not_available_at.get())),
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
        "localBuild" => Outcome::Later(Box::pin(async move { app.local_build(p).await })),
        "pruneCache" => {
            if let Some(root) = p["root"].as_str() {
                hub::spawn(cache::startup(
                    root.into(),
                    app.opts.version.clone(),
                    app.out,
                    app.stop_pruning.subscribe(),
                ));
            }
            Outcome::done()
        }
        "stopPruning" => {
            app.stop_pruning.send_replace(true);
            Outcome::done()
        }
        "started" => {
            app.note_data_format();
            app.local.borrow_mut().last = p["local"].clone();
            app.held.replace(p["held"].as_str().map(str::to_owned));
            app.save_local();
            Outcome::done()
        }
        "held" if app.opts.manual => {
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

/// A published status's "nothing to update" time: `now` for `not-available`, none for any other (main's listener set
/// `notAvailableAt` the same way on every status).
fn not_available_since(status: &Value, now: u64) -> Option<u64> {
    (status["state"] == "not-available").then_some(now)
}

/// What the shell's tray menu reads as it opens (`tray.update`, tauri-shell `tray.rs` `update_of`).
fn tray_answer(status: Value, not_available_at: Option<u64>) -> Value {
    json!({"status": status, "notAvailableAt": not_available_at})
}

/// The owner's method for the tray item's `action` (main's `checkForUpdate()`, `downloadUpdate()`, `applyUpdate()`).
fn tray_run(action: &str) -> Option<(&'static str, Value)> {
    match action {
        "check" => Some(("check", json!({"manual": true}))),
        "download" => Some(("download", Value::Null)),
        "install" => Some(("apply", json!({"device": false}))),
        _ => None,
    }
}

fn has_owner() -> bool {
    OWNER.borrow().is_some()
}

/// The shell's tray (its `client: "shell"` connection; was main's `serveTray`): `appUpdate.tray {}` answers
/// `{status, notAvailableAt}`, idle while main has not opened the owner yet, as main's status was; `appUpdate.run
/// {action}` (`check`, `download` or `install`) runs the item's action, refused while no owner is open, as main's was.
pub fn register(registry: &mut crate::server::Registry) {
    background_work::register(registry);
    registry.add("appUpdate.tray", |_| {
        Box::pin(async move {
            let answer = if has_owner() {
                page_call("tray", Value::Null).await?
            } else {
                tray_answer(json!({"state": "idle"}), None)
            };
            crate::server::Reply::json(&answer)
        })
    });
    registry.add("appUpdate.run", |call| {
        let run = call.params::<Value>().and_then(|p| {
            tray_run(p["action"].as_str().unwrap_or_default())
                .ok_or_else(|| Fault::new("invalid_params", "unknown tray update action"))
        });
        Box::pin(async move {
            let (method, params) = run?;
            if !has_owner() {
                return Err(Fault::new("closed", "App updater is not connected"));
            }
            page_call(method, params).await?;
            crate::server::Reply::json(&Value::Null)
        })
    });
}

/// A window can ask during restore, before the host has supplied install mode and the confirmed-restart bridge.
pub(crate) async fn page_call(method: &'static str, params: Value) -> Result<Value, Fault> {
    let mut owner = OWNER.subscribe();
    let id = owner
        .wait_for(Option::is_some)
        .await
        .map_err(|_| Fault::new("closed", "The update hub stopped"))?
        .expect("ready owner");
    let (tx, rx) = oneshot::channel();
    hub::post(move || {
        let raw = RawValue::from_string(params.to_string()).expect("JSON value");
        match call(id, method, &raw) {
            Outcome::Now(answer) => {
                let _ = tx.send(answer);
            }
            Outcome::Later(future) => hub::spawn(async move {
                let _ = tx.send(future.await);
            }),
        }
    });
    rx.await
        .map_err(|_| Fault::new("closed", "The update hub ended before answering"))?
}

#[cfg(test)]
mod tray_tests {
    use super::*;

    #[test]
    fn the_tray_reads_the_status_and_since_when_nothing_was_out() {
        // index.ts: `notAvailableAt = status.state === "not-available" ? Date.now() : null` on every status.
        assert_eq!(
            not_available_since(&json!({"state": "not-available"}), 7),
            Some(7)
        );
        for state in ["idle", "checking", "available", "downloaded", "error"] {
            assert_eq!(not_available_since(&json!({"state": state}), 7), None);
        }
        // serveTray's `update`: `{status: updateStatus(), notAvailableAt}`.
        assert_eq!(
            tray_answer(
                json!({"state": "not-available", "version": "1.0.0"}),
                Some(1_000)
            ),
            json!({"status": {"state": "not-available", "version": "1.0.0"}, "notAvailableAt": 1_000})
        );
        assert_eq!(
            tray_answer(json!({"state": "idle"}), None),
            json!({"status": {"state": "idle"}, "notAvailableAt": null})
        );
    }

    #[test]
    fn a_tray_action_runs_what_main_ran_for_it() {
        // serveTray's `runUpdate`: checkForUpdate() (manual), downloadUpdate(), applyUpdate("here"); anything else ignored.
        assert_eq!(tray_run("check"), Some(("check", json!({"manual": true}))));
        assert_eq!(tray_run("download"), Some(("download", Value::Null)));
        assert_eq!(
            tray_run("install"),
            Some(("apply", json!({"device": false})))
        );
        assert_eq!(tray_run("apply"), None);
        assert_eq!(tray_run(""), None);
    }
}
