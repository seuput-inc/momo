//! The omp part against fakes of setup, the network and main (was `omp-updater.test.ts`, `omp-auto-takeover.test.ts`,
//! `omp-hold-notice.test.ts`). Each case names the TypeScript case it ports. Main's timers are this test's (a `manual` instance): time
//! moves only through [`H::advance`].

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;

use serde_json::{Value, json};
use tokio::sync::oneshot;
use tokio::task::LocalSet;

use super::super::queue::{Ctx, STEP_MAX_MS};
use super::super::runner::Supervisor;
use super::super::setup::{BeforeInstall, OmpRun, OmpUpdateOutcome};
use super::super::{CHECK_INTERVAL_MS, MAX_CHECK_INTERVAL_MS, Main, Tools, call_tools};
use super::Deps;
use super::hold::{self, Hold, RETELL_MS, Told, VERIFYING_TELL_AFTER_MS};
use super::takeover::{self, Record, Step};
use crate::hub::{LocalFuture, Outcome};
use crate::server::Fault;

const HOUR: u64 = 60 * 60 * 1000;
/// How long [`H::eventually`] waits in real time for what other threads bring in.
const EVENTUALLY_MS: u64 = 30_000;
const TESTED: &str = "18.9.0";
const APP: &str = "0.135.0";
/// 2026-11-20T00:00:00.000Z, when every world starts.
const T0: u64 = 1_795_132_800_000;
const SINCE: &str = "2026-11-19T00:18:00.000Z";

/// What the fakes answer, as the TypeScript harness's `set`.
#[allow(dead_code)]
struct Set {
    latest: String,
    /// The verified list of this release; none verifies whatever the registry calls newest.
    verified: Option<Vec<String>>,
    within: Option<String>,
    holding: Option<(String, String)>,
    installed: Option<String>,
    outcome: OmpUpdateOutcome,
    /// What the next lookups fail with, one each.
    fetch_errors: VecDeque<String>,
    /// Every lookup fails with this while set.
    fetch_error: Option<String>,
    within_errors: VecDeque<String>,
}

/// Stock's settings for the takeover: `value` none stands for no config file (stock's default, off).
#[derive(Default)]
struct Stock {
    value: Option<bool>,
    writes: Vec<bool>,
    reads: u32,
    refuse: Option<String>,
}

/// Main, setup and the network as a test sees them.
#[allow(dead_code)]
struct World {
    set: RefCell<Set>,
    calls: RefCell<Vec<String>>,
    items: RefCell<Vec<Value>>,
    stock: Rc<RefCell<Stock>>,
    /// One-shot gates: a fake waits for its gate once, when one is set.
    fetch_gate: RefCell<Option<oneshot::Receiver<()>>>,
    within_gate: RefCell<Option<oneshot::Receiver<()>>>,
    update_gate: RefCell<Option<oneshot::Receiver<()>>>,
    /// Main's timers: id → when due.
    armed: RefCell<BTreeMap<u64, u64>>,
    scanned: Cell<usize>,
    now: Cell<u64>,
}

impl Main for World {
    crate::tools::test_env!();

    fn push(&self, item: Value) {
        if item["k"] == "ompUpdated" {
            self.calls
                .borrow_mut()
                .push(format!("toast {}", item["version"].as_str().unwrap()));
        }
        self.items.borrow_mut().push(item);
    }

    fn ask(&self, q: &str, payload: Value) -> LocalFuture<Result<Value, Fault>> {
        match q {
            "releaseHelpers" => self.calls.borrow_mut().push("release".into()),
            "resume" => self
                .calls
                .borrow_mut()
                .push(format!("resume {}", payload["updated"])),
            _ => {}
        }
        self.items
            .borrow_mut()
            .push(json!({"k": "ask", "q": q, "payload": payload}));
        Box::pin(async { Ok(Value::Null) })
    }
}

async fn gate(gate: &RefCell<Option<oneshot::Receiver<()>>>) {
    let gate = gate.borrow_mut().take();
    if let Some(gate) = gate {
        let _ = gate.await;
    }
}

struct Fake(Rc<World>);

impl Deps for Fake {
    fn latest(&self, _: &Rc<Tools>) -> LocalFuture<Result<String, String>> {
        let w = Rc::clone(&self.0);
        Box::pin(async move {
            w.calls.borrow_mut().push("fetch".into());
            gate(&w.fetch_gate).await;
            let mut set = w.set.borrow_mut();
            match set.fetch_errors.pop_front().or(set.fetch_error.clone()) {
                Some(error) => Err(error),
                None => Ok(set.latest.clone()),
            }
        })
    }

    fn newest_within(
        &self,
        _: &Rc<Tools>,
        major: u64,
    ) -> LocalFuture<Result<Option<String>, String>> {
        let w = Rc::clone(&self.0);
        Box::pin(async move {
            w.calls.borrow_mut().push(format!("within {major}"));
            gate(&w.within_gate).await;
            let mut set = w.set.borrow_mut();
            match set.within_errors.pop_front() {
                Some(error) => Err(error),
                None => Ok(set.within.clone()),
            }
        })
    }

    fn update(
        &self,
        _: &Rc<Tools>,
        _: &Ctx,
        target: String,
        before: BeforeInstall,
        exact_only: bool,
    ) -> LocalFuture<OmpUpdateOutcome> {
        let w = Rc::clone(&self.0);
        Box::pin(async move {
            let exact = if exact_only { " exact" } else { "" };
            w.calls.borrow_mut().push(format!("update {target}{exact}"));
            let skipped = w.set.borrow().outcome == OmpUpdateOutcome::Skipped;
            if !skipped {
                let _ = before().await;
            }
            gate(&w.update_gate).await;
            let mut set = w.set.borrow_mut();
            if let OmpUpdateOutcome::Updated(version) = &set.outcome {
                set.installed = Some(version.clone());
            }
            set.outcome.clone()
        })
    }

    fn installed(&self, _: &Tools) -> Option<String> {
        self.0.set.borrow().installed.clone()
    }

    fn run_omp(
        &self,
        _: &Rc<Tools>,
        args: Vec<&'static str>,
    ) -> LocalFuture<Result<OmpRun, String>> {
        let stock = Rc::clone(&self.0.stock);
        Box::pin(async move {
            let mut stock = stock.borrow_mut();
            let stdout = match args.as_slice() {
                ["config", "get", "update.auto", "--json"] => {
                    stock.reads += 1;
                    json!({"key": "update.auto", "value": stock.value.unwrap_or(false)})
                }
                ["config", "set", "update.auto", value, "--json"] => match stock.refuse.clone() {
                    Some(by) => json!({"key": "update.auto", "value": false, "overriddenBy": by}),
                    None => {
                        let value = *value == "true";
                        stock.writes.push(value);
                        stock.value = Some(value);
                        json!({"key": "update.auto", "value": value})
                    }
                },
                other => return Err(format!("unexpected omp {other:?}")),
            };
            Ok(OmpRun {
                code: 0,
                stdout: stdout.to_string(),
                stderr: String::new(),
            })
        })
    }
}

fn spawn_local(task: LocalFuture<()>) {
    tokio::task::spawn_local(task);
}

/// Options of a world, as the TypeScript harness's.
struct Opt {
    scheduled: bool,
    enabled: bool,
    installed: Option<&'static str>,
    follow: bool,
}

impl Default for Opt {
    fn default() -> Opt {
        Opt {
            scheduled: true,
            enabled: true,
            installed: Some("18.8.7"),
            follow: true,
        }
    }
}

struct H {
    tools: Rc<Tools>,
    w: Rc<World>,
    dir: Rc<tempfile::TempDir>,
}

fn prefs_file(dir: &tempfile::TempDir) -> String {
    dir.path().join("prefs.json").to_string_lossy().into_owned()
}

fn harness(opt: Opt) -> H {
    harness_in(opt, Rc::new(tempfile::tempdir().unwrap()), Rc::default())
}

/// A world in `dir` with stock's settings `stock`: a relaunch is a second world over the same two.
fn harness_in(opt: Opt, dir: Rc<tempfile::TempDir>, stock: Rc<RefCell<Stock>>) -> H {
    let w = Rc::new(World {
        set: RefCell::new(Set {
            latest: "18.9.0".into(),
            verified: None,
            within: None,
            holding: None,
            installed: opt.installed.map(str::to_owned),
            outcome: OmpUpdateOutcome::Updated("18.9.0".into()),
            fetch_errors: VecDeque::new(),
            fetch_error: None,
            within_errors: VecDeque::new(),
        }),
        calls: RefCell::default(),
        items: RefCell::default(),
        stock,
        fetch_gate: RefCell::default(),
        within_gate: RefCell::default(),
        update_gate: RefCell::default(),
        armed: RefCell::default(),
        scanned: Cell::new(0),
        now: Cell::new(T0),
    });
    let file = prefs_file(&dir);
    crate::prefs::set(&file, "toolsAutoUpdate", json!(opt.enabled)).unwrap();
    crate::prefs::set(&file, "ompFollowVerified", json!(opt.follow)).unwrap();
    let opts = serde_json::from_value(json!({
        "platform": "win32",
        "arch": "x64",
        "toolsDir": dir.path().join("tools").to_string_lossy(),
        "userData": dir.path().to_string_lossy(),
        "appVersion": APP,
        "testedOmp": TESTED,
        "automatic": false,
        "scheduled": {"omp": opt.scheduled, "cli": false, "ext": false},
        "manual": true,
        "now": T0,
    }))
    .unwrap();
    let tools = Tools::new(
        opts,
        w.clone(),
        spawn_local,
        Supervisor::this_binary(),
        STEP_MAX_MS,
    );
    tools.omp.borrow_mut().deps = Rc::new(Fake(Rc::clone(&w)));
    // Setup's detection finds the omp this world has installed (none: missing); its installers never start.
    let mut seams = super::super::setup::Seams::offline();
    let installed = opt.installed.map(str::to_owned);
    seams.detect = Some(Rc::new(move || {
        let mut detection = super::super::setup::Detection::default();
        if let Some(version) = &installed {
            detection
                .presence
                .insert("omp", super::super::setup::Presence::present(version));
            detection.omp = Some("/home/u/.bun/bin/omp".to_owned());
        }
        Box::pin(async move { detection })
    }));
    tools.setup.borrow_mut().seams = seams;
    super::super::cli::offline(&tools);
    H { tools, w, dir }
}

impl H {
    fn call(&self, method: &str) -> Outcome {
        let params = serde_json::value::to_raw_value(&json!({})).unwrap();
        call_tools(&self.tools, method, &params)
    }

    /// Lets every task run until none is ready, then notes main's timers.
    async fn settle(&self) {
        for _ in 0..200 {
            tokio::task::yield_now().await;
        }
        let items = self.w.items.borrow();
        let mut armed = self.w.armed.borrow_mut();
        for item in &items[self.w.scanned.get()..] {
            let timer = item["timer"].as_u64();
            match item["k"].as_str() {
                Some("timer") => {
                    armed.insert(
                        timer.unwrap(),
                        self.w.now.get() + item["ms"].as_u64().unwrap(),
                    );
                }
                Some("clearTimer") => {
                    armed.remove(&timer.unwrap());
                }
                _ => {}
            }
        }
        self.w.scanned.set(items.len());
    }

    /// `vi.advanceTimersByTimeAsync(ms)`: main's timers due by then fire in order, each at its time.
    async fn advance(&self, ms: u64) {
        let target = self.w.now.get() + ms;
        loop {
            self.settle().await;
            let next = {
                let armed = self.w.armed.borrow();
                armed
                    .iter()
                    .filter(|(_, due)| **due <= target)
                    .min_by_key(|(timer, due)| (**due, **timer))
                    .map(|(timer, due)| (*timer, *due))
            };
            let Some((timer, due)) = next else { break };
            self.w.armed.borrow_mut().remove(&timer);
            self.w.now.set(due);
            self.tools.clock.fire(timer, Some(due));
        }
        self.w.now.set(target);
        // Main's clock moved on: one timer that says so (the only one due now: all before it fired).
        let clock = Rc::clone(&self.tools.clock);
        tokio::task::spawn_local(async move { clock.sleep(0).await });
        self.settle().await;
        let dummy = {
            let armed = self.w.armed.borrow();
            armed
                .iter()
                .find(|(_, due)| **due == target)
                .map(|(timer, _)| *timer)
        };
        if let Some(timer) = dummy {
            self.w.armed.borrow_mut().remove(&timer);
            self.tools.clock.fire(timer, Some(target));
        }
        self.settle().await;
    }

    /// [`Self::advance`]`(0)` until `done` holds, letting real time pass between tries: what the hub thread awaits
    /// from other threads (the prefs writer, the blocking pool) lands on a loaded runner's time, not within a count of
    /// yields. Fails naming `what` after [`EVENTUALLY_MS`] of real time.
    async fn eventually(&self, what: &str, done: impl Fn(&Self) -> bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(EVENTUALLY_MS);
        loop {
            self.advance(0).await;
            if done(self) {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "never came within {EVENTUALLY_MS} ms: {what}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }

    /// Whether the omp timer waits for its next tick (its delay armed on main's clock), so a rearm reaches it.
    fn timer_waits(&self) -> bool {
        let due = self.w.now.get() + super::super::next_check_delay(0);
        self.w.armed.borrow().values().any(|armed| *armed == due)
    }

    fn start(&self) {
        assert_eq!(now(self.call("start")), Ok(json!(true)));
    }

    /// Settings › Update now; settles when the pass ended.
    fn update_now(&self) -> LocalFuture<Result<Value, Fault>> {
        match self.call("omp.now") {
            Outcome::Later(answer) => answer,
            Outcome::Now(answer) => Box::pin(async move { answer }),
        }
    }

    fn repair(&self) -> LocalFuture<Result<Value, Fault>> {
        match self.call("omp.repair") {
            Outcome::Later(answer) => answer,
            Outcome::Now(answer) => Box::pin(async move { answer }),
        }
    }

    fn pref_changed(&self) {
        assert_eq!(now(self.call("omp.prefChanged")), Ok(Value::Null));
    }

    fn pref(&self, key: &str, value: Value) {
        crate::prefs::set(&prefs_file(&self.dir), key, value).unwrap();
    }

    fn state(&self) -> Value {
        now(self.call("state")).unwrap()["omp"].clone()
    }

    fn calls(&self) -> Vec<String> {
        self.w.calls.borrow().clone()
    }

    /// Forgets the calls and lines so far (the TypeScript cases' `calls.length = 0`, `logs.length = 0`).
    fn clear(&self) {
        self.w.calls.borrow_mut().clear();
        self.w
            .items
            .borrow_mut()
            .retain(|item| item["k"] == "timer" || item["k"] == "clearTimer");
        self.w.scanned.set(self.w.items.borrow().len());
    }

    fn count(&self, call: &str) -> usize {
        self.calls().iter().filter(|c| c.starts_with(call)).count()
    }

    /// The `omp-update` lines: step and details without `level`.
    fn logs(&self) -> Vec<(String, Value)> {
        self.w
            .items
            .borrow()
            .iter()
            .filter(|item| item["k"] == "log" && item["source"] == "omp-update")
            .map(|item| {
                let mut details = item["details"].clone();
                details.as_object_mut().unwrap().remove("level");
                (item["message"].as_str().unwrap().to_owned(), details)
            })
            .collect()
    }

    fn steps(&self) -> Vec<(String, Value)> {
        self.logs()
            .into_iter()
            .map(|(step, details)| (step, details["path"].clone()))
            .collect()
    }

    fn states(&self) -> Vec<Value> {
        self.w
            .items
            .borrow()
            .iter()
            .filter(|item| item["k"] == "state" && item["part"] == "omp")
            .map(|item| item["state"].clone())
            .collect()
    }

    fn set(&self, change: impl FnOnce(&mut Set)) {
        change(&mut self.w.set.borrow_mut());
    }

    fn close(&self) {
        assert_eq!(now(self.call("close")), Ok(Value::Null));
    }
}

fn now(outcome: Outcome) -> Result<Value, Fault> {
    match outcome {
        Outcome::Now(answer) => answer,
        Outcome::Later(_) => panic!("answered later"),
    }
}

fn held(version: &str, reason: &str) -> (Value, Value) {
    (json!(version), json!(reason))
}

fn held_of(state: &Value) -> Option<(Value, Value)> {
    (!state["held"].is_null()).then(|| {
        (
            state["held"]["version"].clone(),
            state["held"]["reason"].clone(),
        )
    })
}

/// Runs `test` on a local set (the hub's one thread).
fn run<F: Future<Output = ()>>(test: impl FnOnce() -> F) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(LocalSet::new().run_until(test()));
}

// ---- OmpUpdater (omp-updater.test.ts) ------------------------------------------------------------------------------

#[test]
fn checks_at_launch_installs_a_newer_omp_without_a_click_then_every_few_hours() {
    // "checks at launch, installs a newer omp without a click, then checks again every few hours"
    run(|| async {
        let h = harness(Opt::default());
        h.start();
        h.advance(0).await;
        assert_eq!(
            h.calls(),
            [
                "fetch",
                "update 18.9.0 exact",
                "release",
                "resume true",
                "toast 18.9.0"
            ]
        );
        let state = h.state();
        assert_eq!(
            (
                &state["phase"],
                &state["installed"],
                &state["latest"],
                &state["updatedTo"],
                &state["failure"]
            ),
            (
                &json!("idle"),
                &json!("18.9.0"),
                &json!("18.9.0"),
                &json!("18.9.0"),
                &Value::Null
            )
        );
        assert!(h.states().iter().any(|state| state["phase"] == "updating"));
        h.clear();
        h.advance(CHECK_INTERVAL_MS - 1).await;
        assert!(h.calls().is_empty());
        h.advance(1).await;
        assert_eq!(
            h.calls(),
            ["fetch"],
            "up to date: it only asks the registry"
        );
        h.close();
    });
}

#[test]
fn installs_nothing_when_the_latest_is_not_newer() {
    // "installs nothing when the registry's latest is not newer than the installed omp"
    run(|| async {
        let h = harness(Opt {
            installed: Some("18.11.0"),
            ..Opt::default()
        });
        h.start();
        h.advance(0).await;
        assert_eq!(h.calls(), ["fetch"]);
        let state = h.state();
        assert_eq!(
            (&state["latest"], &state["installed"], &state["failure"]),
            (&json!("18.9.0"), &json!("18.11.0"), &Value::Null)
        );
    });
}

#[test]
fn names_the_omp_this_release_was_tested_with() {
    // "names the omp this release was tested with, and a paired device reads it from the host's state" (the schema half
    // stays with app-protocol.ts; main passes `TESTED_OMP_VERSION` as `testedOmp`)
    run(|| async {
        assert_eq!(harness(Opt::default()).state()["tested"], TESTED);
    });
}

#[test]
fn a_canary_of_the_installed_release_is_not_newer_and_a_newer_canary_installs_only_when_asked() {
    // "treats a canary of the installed release as not newer, and installs a canary of a newer release only when asked"
    run(|| async {
        let same = harness(Opt {
            installed: Some("18.9.0"),
            ..Opt::default()
        });
        same.set(|s| s.latest = "18.9.0-canary.3".into());
        same.start();
        same.advance(0).await;
        assert_eq!(same.calls(), ["fetch"]);
        let newer = harness(Opt::default());
        newer.set(|s| {
            s.latest = "18.9.0-canary.3".into();
            s.outcome = OmpUpdateOutcome::Updated("18.9.0-canary.3".into());
        });
        newer.start();
        newer.advance(0).await;
        assert_eq!(newer.count("update"), 0);
        assert_eq!(
            held_of(&newer.state()),
            Some(held("18.9.0-canary.3", "untested"))
        );
        newer.update_now().await.unwrap();
        let calls = newer.calls();
        assert_eq!(calls[calls.len() - 4], "update 18.9.0-canary.3");
    });
}

#[test]
fn leaves_a_missing_omp_to_machine_setup() {
    // "leaves a missing omp to machine setup: no check (stock's needs an omp to run), no failure"
    run(|| async {
        let h = harness(Opt {
            installed: None,
            ..Opt::default()
        });
        h.start();
        h.advance(0).await;
        assert!(h.calls().is_empty());
        let state = h.state();
        assert_eq!(
            (&state["phase"], &state["failure"], &state["latest"]),
            (&json!("idle"), &Value::Null, &Value::Null)
        );
    });
}

#[test]
fn keeps_the_registry_error_backs_off_to_a_day_and_resets_after_a_good_check() {
    // "keeps the registry error as the reason, backs off 4 h → 8 h → 16 h → 24 h, and resets after a good check"
    run(|| async {
        let h = harness(Opt {
            installed: Some("18.9.0"),
            ..Opt::default()
        });
        h.set(|s| s.fetch_error = Some("getaddrinfo ENOTFOUND registry.npmjs.org".into()));
        h.start();
        h.advance(0).await;
        assert_eq!(
            h.state()["failure"],
            json!({"reason": "check", "detail": "getaddrinfo ENOTFOUND registry.npmjs.org"})
        );
        assert_eq!(h.count("fetch"), 1);
        h.advance(8 * HOUR - 1).await;
        assert_eq!(h.count("fetch"), 1);
        h.advance(1).await;
        assert_eq!(h.count("fetch"), 2);
        h.advance(16 * HOUR).await;
        assert_eq!(h.count("fetch"), 3);
        h.advance(MAX_CHECK_INTERVAL_MS).await;
        assert_eq!(h.count("fetch"), 4);
        // The network is back: the failure clears and the next check is a normal interval away.
        h.set(|s| s.fetch_error = None);
        h.advance(MAX_CHECK_INTERVAL_MS).await;
        assert_eq!(h.count("fetch"), 5);
        assert_eq!(h.state()["failure"], Value::Null);
        h.advance(CHECK_INTERVAL_MS).await;
        assert_eq!(h.count("fetch"), 6);
    });
}

#[test]
fn a_failed_install_keeps_its_reason_brings_the_helpers_back_and_retries() {
    // "keeps a failed install's reason in the state, brings the helpers back on the old omp and retries on the next check"
    run(|| async {
        let h = harness(Opt::default());
        h.set(|s| {
            s.outcome =
                OmpUpdateOutcome::Failed(json!({"reason": "install", "detail": "exit 1 — EBUSY"}))
        });
        h.start();
        h.advance(0).await;
        assert_eq!(
            h.calls(),
            ["fetch", "update 18.9.0 exact", "release", "resume false"]
        );
        let state = h.state();
        assert_eq!(
            (
                &state["phase"],
                &state["installed"],
                &state["updatedTo"],
                &state["failure"]
            ),
            (
                &json!("idle"),
                &json!("18.8.7"),
                &Value::Null,
                &json!({"reason": "install", "detail": "exit 1 — EBUSY"})
            )
        );
        h.clear();
        h.set(|s| s.outcome = OmpUpdateOutcome::Updated("18.9.0".into()));
        h.advance(8 * HOUR).await;
        assert_eq!(
            h.calls(),
            [
                "fetch",
                "update 18.9.0 exact",
                "release",
                "resume true",
                "toast 18.9.0"
            ]
        );
        assert_eq!(h.state()["failure"], Value::Null);
    });
}

#[test]
fn a_skipped_install_leaves_no_failure_and_helpers_never_released_stay() {
    // "skipped (omp went missing meanwhile) leaves no failure and no toast; helpers stay if never released"
    run(|| async {
        let h = harness(Opt::default());
        h.set(|s| s.outcome = OmpUpdateOutcome::Skipped);
        h.start();
        h.advance(0).await;
        assert_eq!(h.calls(), ["fetch", "update 18.9.0 exact"]);
        assert_eq!(h.state()["failure"], Value::Null);
        assert_eq!(h.logs().last().unwrap().0, "skipped");
    });
}

#[test]
fn does_nothing_on_a_timer_while_the_pref_is_off_but_update_now_installs() {
    // "does nothing on a timer while the pref is off, but Update now still checks and installs"
    run(|| async {
        let h = harness(Opt {
            enabled: false,
            ..Opt::default()
        });
        h.start();
        h.advance(CHECK_INTERVAL_MS * 3).await;
        assert!(h.calls().is_empty());
        assert_eq!(h.state()["enabled"], false);
        h.update_now().await.unwrap();
        assert_eq!(
            h.calls(),
            [
                "fetch",
                "update 18.9.0",
                "release",
                "resume true",
                "toast 18.9.0"
            ]
        );
    });
}

#[test]
fn turning_the_pref_on_checks_now_and_off_stops_the_timers_checks() {
    // "turning the pref on checks right away; turning it off stops the timer's checks"
    run(|| async {
        let h = harness(Opt {
            enabled: false,
            installed: Some("18.9.0"),
            ..Opt::default()
        });
        h.start();
        // The rearm reaches only a timer that waits: its launch tick (nothing, the pref is off) ended first.
        h.eventually("the omp timer waits", H::timer_waits).await;
        assert_eq!(h.count("fetch"), 0);
        h.pref("toolsAutoUpdate", json!(true));
        h.eventually("the pref reads on", |h| h.tools.auto_update())
            .await;
        h.pref_changed();
        h.eventually("the rearmed check fetches", |h| h.count("fetch") >= 1)
            .await;
        assert_eq!(h.count("fetch"), 1);
        h.eventually("the pass ended and the timer waits again", |h| {
            h.state()["phase"] == "idle" && h.timer_waits()
        })
        .await;
        h.pref("toolsAutoUpdate", json!(false));
        h.eventually("the pref reads off", |h| !h.tools.auto_update())
            .await;
        h.pref_changed();
        h.advance(CHECK_INTERVAL_MS * 2).await;
        assert_eq!(h.count("fetch"), 1);
    });
}

#[test]
fn never_checks_on_its_own_in_a_launch_that_does_not_schedule() {
    // "never checks on its own in a launch that does not schedule (dev, tests); Update now still works"
    run(|| async {
        let h = harness(Opt {
            scheduled: false,
            ..Opt::default()
        });
        h.start();
        h.advance(CHECK_INTERVAL_MS * 3).await;
        assert!(h.calls().is_empty());
        assert_eq!(h.state()["scheduled"], false);
        h.update_now().await.unwrap();
        assert_eq!(h.count("update"), 1);
    });
}

#[test]
fn update_now_during_a_check_joins_it() {
    // "one run at a time: Update now during a check joins it"
    run(|| async {
        let h = harness(Opt {
            installed: Some("18.9.0"),
            ..Opt::default()
        });
        let (open, gate) = oneshot::channel();
        *h.w.fetch_gate.borrow_mut() = Some(gate);
        h.start();
        h.settle().await;
        let joined = h.update_now();
        open.send(()).unwrap();
        joined.await.unwrap();
        h.advance(0).await;
        assert_eq!(h.count("fetch"), 1);
    });
}

#[test]
fn never_runs_after_the_close() {
    // "never runs after dispose"
    run(|| async {
        let h = harness(Opt::default());
        h.close();
        assert_eq!(now(h.call("start")), Ok(json!(false)));
        assert_eq!(h.update_now().await.unwrap_err().code, "tools_closed");
        h.advance(CHECK_INTERVAL_MS).await;
        assert!(h.calls().is_empty());
    });
}

#[test]
fn a_quit_during_an_install_starts_nothing_after_it() {
    // "starts nothing after a quit that lands during an install: no resume, no toast, helpers stay down"
    // "does not resume the helpers after a failed install that lands once disposed"
    run(|| async {
        for outcome in [
            OmpUpdateOutcome::Updated("18.9.0".into()),
            OmpUpdateOutcome::Failed(json!({"reason": "cancelled"})),
        ] {
            let h = harness(Opt::default());
            h.set(|s| s.outcome = outcome);
            let (open, gate) = oneshot::channel();
            *h.w.update_gate.borrow_mut() = Some(gate);
            h.start();
            h.advance(0).await;
            assert_eq!(h.calls(), ["fetch", "update 18.9.0 exact", "release"]);
            h.close();
            let _ = open.send(());
            h.advance(CHECK_INTERVAL_MS * 2).await;
            assert_eq!(h.calls(), ["fetch", "update 18.9.0 exact", "release"]);
        }
    });
}

#[test]
fn update_now_shows_checking_in_the_state_right_after_the_call() {
    // "Update now starts its check within the call: the phase is checking before anything is awaited"
    run(|| async {
        let h = harness(Opt {
            installed: Some("18.9.0"),
            ..Opt::default()
        });
        let run = h.update_now();
        assert_eq!(h.state()["phase"], "checking");
        run.await.unwrap();
        assert_eq!(h.state()["phase"], "idle");
    });
}

#[test]
fn a_cancelled_install_backs_off_like_any_failure() {
    // "a cancelled install backs off like any other failure"
    run(|| async {
        let h = harness(Opt::default());
        h.set(|s| s.outcome = OmpUpdateOutcome::Failed(json!({"reason": "cancelled"})));
        h.start();
        h.advance(0).await;
        assert_eq!(h.count("update"), 1);
        h.advance(CHECK_INTERVAL_MS).await;
        assert_eq!(h.count("update"), 1);
        h.advance(CHECK_INTERVAL_MS).await;
        assert_eq!(h.count("update"), 2);
    });
}

#[test]
fn a_skipped_install_keeps_the_back_off_before_it() {
    // "an install that was skipped keeps the back-off of the failures before it"
    run(|| async {
        let h = harness(Opt::default());
        h.set(|s| {
            s.fetch_errors.push_back("offline".into());
            s.outcome = OmpUpdateOutcome::Skipped;
        });
        h.start();
        h.advance(0).await;
        h.advance(8 * HOUR).await;
        assert_eq!(h.calls(), ["fetch", "fetch", "update 18.9.0 exact"]);
        h.advance(8 * HOUR - 1).await;
        assert_eq!(h.count("fetch"), 2, "still one failure in a row: 8 h again");
        h.advance(1).await;
        assert_eq!(h.count("fetch"), 3);
    });
}

#[test]
fn a_pref_change_checks_now_and_restarts_the_timer_but_not_during_a_check_or_before_start() {
    // "a pref change checks now and restarts the timer from there; during a check, or before start, it starts none"
    run(|| async {
        let h = harness(Opt {
            installed: Some("18.9.0"),
            ..Opt::default()
        });
        h.pref_changed();
        h.advance(0).await;
        assert_eq!(h.count("fetch"), 0);
        assert_eq!(h.states().len(), 1);
        h.start();
        h.advance(HOUR).await;
        assert_eq!(h.count("fetch"), 1);
        h.pref_changed();
        h.advance(0).await;
        assert_eq!(h.count("fetch"), 2);
        // The launch timer (due at 4 h) is gone: the next check is 4 h after the pref change.
        h.advance(CHECK_INTERVAL_MS - 1).await;
        assert_eq!(h.count("fetch"), 2);
        h.advance(1).await;
        assert_eq!(h.count("fetch"), 3);
        let (open, gate) = oneshot::channel();
        *h.w.fetch_gate.borrow_mut() = Some(gate);
        let running = h.update_now();
        h.settle().await;
        h.pref_changed();
        open.send(()).unwrap();
        running.await.unwrap();
        h.advance(0).await;
        assert_eq!(h.count("fetch"), 4);
        // The timer still counts from the last scheduled check.
        h.advance(CHECK_INTERVAL_MS).await;
        assert_eq!(h.count("fetch"), 5);
    });
}

#[test]
fn a_pass_past_its_bound_fails_and_brings_the_helpers_back() {
    // New with the one queue: an omp pass is bound like every step (it ran beside the chain unbound).
    run(|| async {
        let h = harness(Opt::default());
        let (_open, gate) = oneshot::channel::<()>();
        *h.w.update_gate.borrow_mut() = Some(gate);
        h.start();
        h.advance(STEP_MAX_MS).await;
        assert_eq!(
            h.calls(),
            ["fetch", "update 18.9.0 exact", "release", "resume false"]
        );
        let state = h.state();
        assert_eq!(
            (&state["phase"], &state["failure"]["reason"]),
            (&json!("idle"), &json!("install"))
        );
        assert!(h.w.items.borrow().iter().any(|item| item["k"] == "stalled"));
        // A failure in a row: 8 h to the next check.
        h.set(|s| s.installed = Some("18.9.0".into()));
        h.advance(8 * HOUR - 1).await;
        assert_eq!(h.count("fetch"), 1);
        h.advance(1).await;
        assert_eq!(h.count("fetch"), 2);
    });
}

// ---- OmpUpdater exact tested-version pin -----------------------------------------------------------------------

#[test]
fn an_untested_minor_in_the_same_major_is_held_and_not_installed_unasked() {
    run(|| async {
        let h = harness(Opt {
            installed: Some(TESTED),
            ..Opt::default()
        });
        h.set(|s| {
            s.latest = "18.10.0".into();
            s.outcome = OmpUpdateOutcome::Updated("18.10.0".into());
        });
        h.start();
        h.advance(0).await;
        assert_eq!(h.calls(), ["fetch"]);
        let state = h.state();
        // The tested major's own minor: held as untested, never said to be another major.
        assert_eq!(held_of(&state), Some(held("18.10.0", "untested")));
        assert!(state.get("verified").is_none(), "{state}");
        h.advance(CHECK_INTERVAL_MS).await;
        assert_eq!(h.count("update"), 0);
        // Explicit "Update now" still installs the held release.
        h.clear();
        h.update_now().await.unwrap();
        assert_eq!(
            h.calls(),
            [
                "fetch",
                "update 18.10.0",
                "release",
                "resume true",
                "toast 18.10.0"
            ]
        );
        assert_eq!(h.state()["held"], Value::Null);
    });
}

#[test]
fn an_untested_major_is_held_while_bringing_older_installs_up_to_exact_tested() {
    run(|| async {
        let h = harness(Opt {
            installed: Some("18.8.0"),
            ..Opt::default()
        });
        h.set(|s| {
            s.latest = "19.0.0".into();
            s.outcome = OmpUpdateOutcome::Updated(TESTED.into());
        });
        h.start();
        h.advance(0).await;
        assert_eq!(
            h.calls(),
            [
                "fetch",
                "update 18.9.0 exact",
                "release",
                "resume true",
                "toast 18.9.0"
            ]
        );
        let state = h.state();
        assert_eq!(state["installed"], TESTED);
        assert_eq!(held_of(&state), Some(held("19.0.0", "untested-major")));
        let steps: Vec<String> = h.logs().into_iter().map(|(step, _)| step).collect();
        assert_eq!(steps, ["checked", "held", "started", "finished"]);
    });
}

#[test]
fn the_hold_reason_names_a_major_only_when_the_major_is_above_the_tested_one() {
    // The owner's report (Settings › Updates on a paired Mac): omp 19.4.1 held against the tested 19.2.0 was said to
    // be another major.
    assert_eq!(super::untested_reason("19.4.1", "19.2.0"), "untested");
    assert_eq!(super::untested_reason("19.2.1", "19.2.0"), "untested");
    assert_eq!(
        super::untested_reason("19.4.1-canary.2", "19.2.0"),
        "untested"
    );
    assert_eq!(super::untested_reason("20.0.0", "19.2.0"), "untested-major");
    assert_eq!(
        super::untested_reason("v20.1.0", "19.2.0"),
        "untested-major"
    );
    assert_eq!(super::untested_reason("nightly-3f2a", "19.2.0"), "untested");
    assert_eq!(super::untested_reason("20.0.0", "unknown"), "untested");
}

#[test]
fn a_minor_and_a_major_above_the_tested_omp_are_held_with_their_own_reasons() {
    run(|| async {
        let minor = harness(Opt {
            installed: Some(TESTED),
            ..Opt::default()
        });
        minor.set(|s| s.latest = "18.11.2".into());
        minor.start();
        minor.advance(0).await;
        assert_eq!(held_of(&minor.state()), Some(held("18.11.2", "untested")));
        let held_line = minor
            .logs()
            .into_iter()
            .find(|(step, _)| step == "held")
            .unwrap()
            .1;
        assert_eq!(held_line["reason"], "untested");

        let major = harness(Opt {
            installed: Some(TESTED),
            ..Opt::default()
        });
        major.set(|s| s.latest = "19.0.0".into());
        major.start();
        major.advance(0).await;
        assert_eq!(
            held_of(&major.state()),
            Some(held("19.0.0", "untested-major"))
        );
        assert_eq!(minor.count("update") + major.count("update"), 0);
    });
}

#[test]
fn an_omp_already_at_or_past_the_held_version_has_nothing_held() {
    // The owner's report: "current 19.4.1 · latest 19.4.1" beside "a new omp 19.4.1 is out": the hold the last check
    // saw outlived an omp installed outside the pass (an `omp update` in a terminal, setup's install).
    run(|| async {
        let h = harness(Opt {
            installed: Some(TESTED),
            ..Opt::default()
        });
        h.set(|s| s.latest = "18.10.0".into());
        h.start();
        h.advance(0).await;
        assert_eq!(held_of(&h.state()), Some(held("18.10.0", "untested")));
        // omp moved to the held version without a pass: the state holds nothing, and no line says otherwise.
        h.set(|s| s.installed = Some("18.10.0".into()));
        let state = h.state();
        assert_eq!(state["installed"], "18.10.0");
        assert_eq!(state["held"], Value::Null);
        // Past it, too.
        h.set(|s| s.installed = Some("18.10.1".into()));
        assert_eq!(h.state()["held"], Value::Null);
        // The next check agrees: the installed omp is the newest, nothing is held or installed.
        h.set(|s| s.installed = Some("18.10.0".into()));
        h.clear();
        h.advance(CHECK_INTERVAL_MS).await;
        assert_eq!(h.calls(), ["fetch"]);
        assert_eq!(h.state()["held"], Value::Null);
        assert!(
            h.states().iter().all(|state| state["held"].is_null()),
            "{:?}",
            h.states()
        );
    });
}

#[test]
fn never_steps_down_nor_installs_unreadable_release_unasked() {
    run(|| async {
        let h = harness(Opt {
            installed: Some("19.0.0"),
            ..Opt::default()
        });
        h.set(|s| s.latest = "19.0.0".into());
        h.start();
        h.advance(0).await;
        assert_eq!(h.count("update"), 0);
        assert_eq!(h.state()["held"], Value::Null);
        h.set(|s| s.latest = "19.0.1".into());
        h.advance(CHECK_INTERVAL_MS).await;
        assert_eq!(h.count("update"), 0);
        assert_eq!(held_of(&h.state()), Some(held("19.0.1", "untested-major")));
        h.set(|s| s.latest = "nightly-3f2a".into());
        h.advance(CHECK_INTERVAL_MS).await;
        assert_eq!(h.count("update"), 0);
        // A version whose major cannot be read is untested, never called another major.
        assert_eq!(held_of(&h.state()), Some(held("nightly-3f2a", "untested")));
    });
}

#[test]
fn the_repair_pass_respects_pref_schedule_and_exact_tested_pin() {
    run(|| async {
        for (opt, reason) in [
            (
                Opt {
                    enabled: false,
                    installed: Some("18.8.0"),
                    ..Opt::default()
                },
                "auto-update-off",
            ),
            (
                Opt {
                    scheduled: false,
                    installed: Some("18.8.0"),
                    ..Opt::default()
                },
                "not-scheduled",
            ),
        ] {
            let h = harness(opt);
            assert_eq!(h.repair().await, Ok(Value::Null));
            assert!(h.calls().is_empty());
            assert_eq!(
                h.logs(),
                [(
                    "skipped".into(),
                    json!({"path": "repair", "reason": reason})
                )]
            );
        }
        let h = harness(Opt {
            installed: Some("18.8.0"),
            ..Opt::default()
        });
        h.repair().await.unwrap();
        assert_eq!(
            h.calls(),
            [
                "fetch",
                "update 18.9.0 exact",
                "release",
                "resume true",
                "toast 18.9.0"
            ]
        );
        let repair = json!("repair");
        assert_eq!(
            h.steps(),
            [
                ("checked".into(), repair.clone()),
                ("started".into(), repair.clone()),
                ("finished".into(), repair)
            ]
        );
        let h = harness(Opt {
            installed: Some(TESTED),
            ..Opt::default()
        });
        h.set(|s| s.latest = "18.10.0".into());
        h.repair().await.unwrap();
        assert_eq!(h.count("update"), 0);
        assert_eq!(held_of(&h.state()), Some(held("18.10.0", "untested")));
    });
}

#[test]
fn the_repair_call_leaves_a_missing_or_broken_omp_to_setup() {
    run(|| async {
        let h = harness(Opt::default());
        h.tools.setup.borrow_mut().items[2].presence =
            Some(super::super::setup::Presence::Broken {
                detail: "compiled".into(),
                path: None,
            });
        assert_eq!(h.repair().await, Ok(Value::Null), "setup's retry, queued");
        assert!(h.calls().is_empty());
        assert!(
            h.logs()
                .iter()
                .all(|(_, details)| details["path"] == "setup")
        );
    });
}

#[test]
fn a_click_before_or_after_version_selection_follows_the_pass_boundary() {
    run(|| async {
        let h = harness(Opt {
            installed: Some(TESTED),
            ..Opt::default()
        });
        h.set(|s| {
            s.latest = "19.0.0".into();
            s.outcome = OmpUpdateOutcome::Updated("19.0.0".into());
        });
        let (open, gate) = oneshot::channel();
        *h.w.fetch_gate.borrow_mut() = Some(gate);
        h.start();
        h.settle().await;
        let clicked = h.update_now();
        open.send(()).unwrap();
        clicked.await.unwrap();
        assert_eq!(
            h.calls(),
            [
                "fetch",
                "update 19.0.0",
                "release",
                "resume true",
                "toast 19.0.0"
            ]
        );
        let manual = json!("manual");
        assert_eq!(
            h.steps(),
            [
                ("checked".into(), manual.clone()),
                ("started".into(), manual.clone()),
                ("finished".into(), manual)
            ]
        );
        let h = harness(Opt {
            installed: Some("18.8.0"),
            ..Opt::default()
        });
        h.set(|s| {
            s.latest = "19.0.0".into();
            s.outcome = OmpUpdateOutcome::Updated(TESTED.into());
        });
        let (open, gate) = oneshot::channel();
        *h.w.update_gate.borrow_mut() = Some(gate);
        h.start();
        h.advance(0).await;
        let clicked = h.update_now();
        open.send(()).unwrap();
        clicked.await.unwrap();
        assert_eq!(
            h.calls(),
            [
                "fetch",
                "update 18.9.0 exact",
                "release",
                "resume true",
                "toast 18.9.0"
            ]
        );
        assert_eq!(held_of(&h.state()), Some(held("19.0.0", "untested-major")));
    });
}

#[test]
fn writes_a_line_for_a_failed_check_and_a_failed_install() {
    run(|| async {
        let h = harness(Opt {
            installed: Some("18.8.0"),
            ..Opt::default()
        });
        h.set(|s| {
            s.fetch_errors
                .push_back("getaddrinfo ENOTFOUND registry.npmjs.org".into())
        });
        h.start();
        h.advance(0).await;
        assert_eq!(
            h.logs(),
            [(
                "failed".into(),
                json!({"path": "launch", "reason": "check", "detail": "getaddrinfo ENOTFOUND registry.npmjs.org"})
            )]
        );
        h.clear();
        h.set(|s| {
            s.latest = "18.10.0".into();
            s.outcome =
                OmpUpdateOutcome::Failed(json!({"reason": "install", "detail": "exit 1 — EBUSY"}));
        });
        h.update_now().await.unwrap();
        assert_eq!(
            h.logs(),
            [
                (
                    "checked".into(),
                    json!({"path": "manual", "installed": "18.8.0", "latest": "18.10.0", "tested": TESTED})
                ),
                (
                    "started".into(),
                    json!({"path": "manual", "from": "18.8.0", "target": "18.10.0"})
                ),
                (
                    "failed".into(),
                    json!({"path": "manual", "target": "18.10.0", "reason": "install", "detail": "exit 1 — EBUSY"})
                ),
            ]
        );
        assert_eq!(
            h.w.items
                .borrow()
                .iter()
                .rev()
                .find(|item| item["k"] == "log")
                .unwrap()["details"]["level"],
            "warn"
        );
    });
}

#[test]
fn a_hold_is_written_as_main_sends_it_whichever_the_reason() {
    let hold = |reason, since: Option<&str>| Hold {
        version: "19.0.0".into(),
        reason,
        since: since.map(str::to_owned),
    };
    assert_eq!(
        json!(hold("verifying", None)),
        json!({"version": "19.0.0", "reason": "verifying"})
    );
    assert_eq!(
        json!(hold("failed", Some(SINCE))),
        json!({"version": "19.0.0", "reason": "failed", "since": SINCE})
    );
    assert_eq!(
        json!(hold("untested-major", None)),
        json!({"version": "19.0.0", "reason": "untested-major"})
    );
    assert_eq!(
        json!(hold("untested", None)),
        json!({"version": "19.0.0", "reason": "untested"})
    );
    // Every reason main is sent reads back as itself (`hold_of`, what the notice reads).
    for reason in ["verifying", "failed", "untested", "untested-major"] {
        let read = super::hold_of(&json!(hold(reason, None))).unwrap();
        assert_eq!(read.reason, reason);
    }
    // Neither untested hold is a notification: Settings says them.
    for reason in ["untested", "untested-major"] {
        let (notice, told) = hold::notice(Some(&hold(reason, Some(SINCE))), None, T0 as f64);
        assert_eq!((notice, told), (None, None), "{reason}");
    }
}

// ---- The hold notice (omp-hold-notice.test.ts) --------------------------------------------------------------------

fn since_ms() -> f64 {
    crate::care::date_parse("2026-11-20T00:00:00.000Z").unwrap() as f64
}

fn at(ms: f64) -> f64 {
    since_ms() + ms
}

fn hold(version: &str, reason: &'static str) -> Hold {
    Hold {
        version: version.into(),
        reason,
        since: Some("2026-11-20T00:00:00.000Z".into()),
    }
}

#[test]
fn a_failed_hold_is_told_once_then_after_a_day_then_never() {
    // "tells a hold once when first seen, once more after a day with the days, then never again"
    // "tells a hold first seen days late once, with its days, and sends no second notice"
    // "tells a newer held version afresh"
    let failed = hold("19.1.0", "failed");
    let h = 3_600_000.0;
    let (first, told) = hold::notice(Some(&failed), None, at(60_000.0));
    assert_eq!(
        first.as_ref().map(|n| (n.reason, n.days)),
        Some(("failed", 0.0))
    );
    assert_eq!(
        hold::notice(Some(&failed), told.clone(), at(RETELL_MS - 1.0)).0,
        None
    );
    let (second, told) = hold::notice(Some(&failed), told, at(RETELL_MS + h));
    assert_eq!(second.map(|n| n.days), Some(1.0));
    assert_eq!(
        hold::notice(Some(&failed), told, at(5.0 * RETELL_MS)).0,
        None
    );
    let (late, told) = hold::notice(Some(&failed), None, at(3.0 * RETELL_MS + 1.0));
    assert_eq!(late.map(|n| n.days), Some(3.0));
    assert_eq!(
        hold::notice(Some(&failed), told, at(4.0 * RETELL_MS)).0,
        None
    );
    let told = hold::notice(Some(&failed), None, at(0.0)).1;
    let next = hold::notice(Some(&hold("19.1.1", "failed")), told, at(1000.0)).0;
    assert_eq!(next.map(|n| n.version), Some("19.1.1".into()));
}

#[test]
fn a_verifying_hold_is_told_after_six_hours_then_every_day() {
    // "says nothing for 6 hours, then tells once with the hours, not again within 24 h, and again after them"
    // "stops once the version is verified or installed: no hold is said, whatever was told"
    let verifying = hold("19.2.0", "verifying");
    let h = 3_600_000.0;
    assert_eq!(
        hold::notice(Some(&verifying), None, at(VERIFYING_TELL_AFTER_MS - 1.0)),
        (None, None)
    );
    let (first, told) = hold::notice(Some(&verifying), None, at(VERIFYING_TELL_AFTER_MS));
    assert_eq!(first.map(|n| (n.hours, n.days)), Some((6.0, 0.0)));
    for later in [h, 4.0 * h, RETELL_MS - 1.0] {
        assert_eq!(
            hold::notice(
                Some(&verifying),
                told.clone(),
                at(VERIFYING_TELL_AFTER_MS + later)
            )
            .0,
            None
        );
    }
    let (again, told) = hold::notice(
        Some(&verifying),
        told,
        at(VERIFYING_TELL_AFTER_MS + RETELL_MS),
    );
    assert_eq!(again.map(|n| (n.hours, n.days)), Some((30.0, 1.0)));
    let third = hold::notice(
        Some(&verifying),
        told.clone(),
        at(VERIFYING_TELL_AFTER_MS + 2.0 * RETELL_MS),
    )
    .0;
    assert_eq!(third.map(|n| n.days), Some(2.0));
    assert_eq!(
        hold::notice(None, told.clone(), at(5.0 * RETELL_MS)),
        (None, told)
    );
}

#[test]
fn a_newer_release_starts_its_own_clock_and_never_a_hold_without_its_time() {
    // "a newer release starts its own clock, and the same release failing is told at once"
    // "never tells a hold without a first-seen time, or the default passes' major hold"
    let verifying = hold("19.2.0", "verifying");
    let told = hold::notice(Some(&verifying), None, at(VERIFYING_TELL_AFTER_MS)).1;
    let newer = Hold {
        since: Some(crate::care::iso_of(at(VERIFYING_TELL_AFTER_MS))),
        ..hold("19.2.1", "verifying")
    };
    assert_eq!(
        hold::notice(
            Some(&newer),
            told.clone(),
            at(VERIFYING_TELL_AFTER_MS + 3_600_000.0)
        )
        .0,
        None
    );
    let failing = hold::notice(
        Some(&hold("19.2.0", "failed")),
        told,
        at(VERIFYING_TELL_AFTER_MS + 3_600_000.0),
    )
    .0;
    assert_eq!(failing.map(|n| n.reason), Some("failed"));
    let unknown = Hold {
        since: None,
        ..verifying
    };
    assert_eq!(
        hold::notice(Some(&unknown), None, at(10.0 * RETELL_MS)).0,
        None
    );
    let major = Hold {
        since: None,
        ..hold("19.0.0", "untested-major")
    };
    assert_eq!(hold::notice(Some(&major), None, at(0.0)).0, None);
}

#[test]
fn reads_back_only_its_own_records() {
    // "reads back only a told record of its own shape"
    // "keeps the first time a version was seen held, and starts over for another version"
    let told = json!({"version": "19.1.0", "reason": "failed", "at": 5, "count": 1});
    assert_eq!(
        hold::parse_told(Some(&told)),
        Some(Told {
            version: "19.1.0".into(),
            reason: "failed".into(),
            at: 5.0,
            count: 1.0
        })
    );
    assert_eq!(hold::parse_told(Some(&told)).unwrap().to_value(), told);
    assert_eq!(
        hold::parse_told(Some(&json!({"version": "19.1.0", "retold": true}))),
        None
    );
    assert_eq!(
        hold::parse_told(Some(
            &json!({"version": "19.1.0", "reason": "untested-major", "at": 5, "count": 1})
        )),
        None
    );
    assert_eq!(hold::parse_told(Some(&json!("19.1.0"))), None);
    let start = since_ms() as u64;
    let (first, store) = hold::held_since(None, "19.2.0", start);
    assert_eq!(first, "2026-11-20T00:00:00.000Z");
    assert_eq!(store, Some(json!({"version": "19.2.0", "at": first})));
    assert_eq!(
        hold::held_since(store.as_ref(), "19.2.0", start + 9 * HOUR),
        (first.clone(), None)
    );
    let later = crate::care::iso_of((start + 9 * HOUR) as f64);
    assert_eq!(
        hold::held_since(store.as_ref(), "19.2.1", start + 9 * HOUR),
        (
            later.clone(),
            Some(json!({"version": "19.2.1", "at": later}))
        )
    );
    assert!(
        hold::held_since(
            Some(&json!({"version": "19.2.0", "at": "not a time"})),
            "19.2.0",
            start
        )
        .1
        .is_some()
    );
}

// ---- OmpAutoTakeover (omp-auto-takeover.test.ts) ------------------------------------------------------------------

fn takeover_world(
    initial: Option<bool>,
    enabled: bool,
) -> (Rc<tempfile::TempDir>, Rc<RefCell<Stock>>) {
    let stock = Rc::new(RefCell::new(Stock {
        value: initial,
        ..Stock::default()
    }));
    let dir = Rc::new(tempfile::tempdir().unwrap());
    let file = prefs_file(&dir);
    crate::prefs::set(&file, "ompFollowVerified", json!(enabled)).unwrap();
    (dir, stock)
}

fn launch(dir: &Rc<tempfile::TempDir>, stock: &Rc<RefCell<Stock>>, enabled: bool) -> H {
    harness_in(
        Opt {
            follow: enabled,
            ..Opt::default()
        },
        Rc::clone(dir),
        Rc::clone(stock),
    )
}

async fn sync(h: &H) {
    takeover::sync(&h.tools);
    h.settle().await;
}

fn takeover_steps(h: &H) -> Vec<String> {
    h.logs()
        .into_iter()
        .map(|(step, _)| step)
        .filter(|step| step.starts_with("stock-auto"))
        .collect()
}

#[test]
fn takes_an_on_value_once_and_gives_it_back_when_the_switch_goes_off() {
    // "round trip: takes an on value once, records it, and gives it back when the switch goes off"
    run(|| async {
        let (dir, stock) = takeover_world(Some(true), true);
        let h = launch(&dir, &stock, true);
        sync(&h).await;
        assert_eq!(
            (stock.borrow().value, stock.borrow().writes.clone()),
            (Some(false), vec![false])
        );
        assert_eq!(h.state()["stockAutoTaken"], true);
        let file = dir.path().join("omp-auto-takeover.json");
        let at = crate::care::iso_of(T0 as f64);
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            format!(
                "{{\n\t\"record\": {{\n\t\t\"state\": \"taken\",\n\t\t\"before\": true,\n\t\t\"wrote\": false,\n\t\t\"at\": \"{at}\",\n\t\t\"by\": \"Momo {APP}\"\n\t}}\n}}\n"
            )
        );
        // A relaunch reads the record and takes nothing twice.
        let relaunched = launch(&dir, &stock, true);
        sync(&relaunched).await;
        assert_eq!(stock.borrow().writes, [false]);
        relaunched.pref("ompFollowVerified", json!(false));
        sync(&relaunched).await;
        assert_eq!(
            (stock.borrow().value, stock.borrow().writes.clone()),
            (Some(true), vec![false, true])
        );
        assert_eq!(relaunched.state()["stockAutoTaken"], false);
        assert_eq!(takeover_steps(&h), ["stock-auto-taken"]);
        assert_eq!(takeover_steps(&relaunched), ["stock-auto-given-back"]);
        assert_eq!(
            relaunched.logs().last().unwrap().1,
            json!({"key": "update.auto", "value": true, "taken": at})
        );
    });
}

#[test]
fn a_persons_change_in_between_wins() {
    // "a person's change in between wins: nothing is written over it while the switch stays on, nor when it goes off"
    run(|| async {
        let (dir, stock) = takeover_world(Some(true), true);
        let h = launch(&dir, &stock, true);
        sync(&h).await;
        stock.borrow_mut().value = Some(true);
        sync(&h).await;
        assert_eq!(stock.borrow().writes, [false]);
        assert_eq!(h.state()["stockAutoTaken"], false);
        sync(&launch(&dir, &stock, true)).await;
        h.pref("ompFollowVerified", json!(false));
        sync(&h).await;
        assert_eq!(
            (stock.borrow().value, stock.borrow().writes.clone()),
            (Some(true), vec![false])
        );
        assert_eq!(
            takeover_steps(&h),
            ["stock-auto-taken", "stock-auto-let-go"]
        );
        // Turning the switch on again later is a fresh start.
        h.pref("ompFollowVerified", json!(true));
        sync(&h).await;
        assert_eq!(
            (stock.borrow().value, stock.borrow().writes.clone()),
            (Some(false), vec![false, false])
        );
    });
}

#[test]
fn leaves_an_off_value_or_no_config_alone() {
    // "leaves a value that was off already alone, both ways, and records nothing"
    // "leaves a computer with no config file alone (stock's default is off)"
    run(|| async {
        let (dir, stock) = takeover_world(Some(false), true);
        let h = launch(&dir, &stock, true);
        sync(&h).await;
        h.pref("ompFollowVerified", json!(false));
        sync(&h).await;
        assert!(stock.borrow().writes.is_empty());
        assert_eq!(h.state()["stockAutoTaken"], false);
        assert!(takeover_steps(&h).is_empty());
        let (dir, stock) = takeover_world(None, true);
        sync(&launch(&dir, &stock, true)).await;
        assert_eq!(
            (stock.borrow().value, stock.borrow().writes.is_empty()),
            (None, true)
        );
    });
}

#[test]
fn an_momo_that_does_not_follow_never_reads_stocks_config() {
    // "an Momo that does not follow the verified list neither reads nor writes stock's config, launch after launch"
    run(|| async {
        let (dir, stock) = takeover_world(Some(true), false);
        let first = launch(&dir, &stock, false);
        sync(&first).await;
        sync(&launch(&dir, &stock, false)).await;
        assert_eq!(
            (stock.borrow().reads, stock.borrow().writes.is_empty()),
            (0, true)
        );
        assert!(takeover_steps(&first).is_empty());
        // Nor does the launch's start in a launch that does not update omp on its own.
        let h = harness_in(
            Opt {
                scheduled: false,
                ..Opt::default()
            },
            Rc::clone(&dir),
            Rc::clone(&stock),
        );
        h.start();
        h.settle().await;
        assert_eq!(stock.borrow().reads, 0);
    });
}

#[test]
fn does_nothing_while_stock_cannot_say_and_logs_a_refused_write() {
    // "does nothing while stock cannot say its value, and logs a write stock refused"
    assert_eq!(takeover::step(true, None, None), Step::None);
    assert_eq!(
        takeover::step(
            false,
            Some(false),
            Some(&Record::Left {
                current: false,
                at: String::new(),
                by: String::new()
            })
        ),
        Step::Forget
    );
    run(|| async {
        let (dir, stock) = takeover_world(Some(true), true);
        stock.borrow_mut().refuse = Some("OMP_UPDATE_AUTO".into());
        let h = launch(&dir, &stock, true);
        sync(&h).await;
        assert_eq!(h.state()["stockAutoTaken"], false);
        assert_eq!(
            h.logs().last().unwrap(),
            &(
                "stock-auto-failed".into(),
                json!({"key": "update.auto", "step": "take", "detail": "written, but OMP_UPDATE_AUTO overrides it"})
            )
        );
    });
}

#[test]
fn the_launch_and_a_pref_change_settle_stocks_value_in_a_launch_that_updates_omp() {
    // index.ts: `stockAuto.sync()` after setup's first pass and on either pref's change, only when omp updates are
    // scheduled.
    run(|| async {
        let (dir, stock) = takeover_world(Some(true), true);
        let h = launch(&dir, &stock, true);
        h.start();
        h.advance(0).await;
        assert_eq!(stock.borrow().writes, [false]);
        h.pref("toolsAutoUpdate", json!(false));
        h.pref_changed();
        h.settle().await;
        assert_eq!(stock.borrow().writes, [false, true]);
    });
}
