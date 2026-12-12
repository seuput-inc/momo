//! The order of an approved quit. The desktop runs each step's prompts, listeners and effects
//! (`native_hook` or the host's `app.quitHook`). This decides which step runs next, sends each committing step once and drops answers that
//! are no longer current. No lock is held while a step is sent or answered. A quit the shell asks for itself (the
//! app menu, the tray, the last window, a restart dialog, a signal) is written to `gui-runtime.jsonl` here, with who
//! asked, and the chain's next step tells Node it was asked (`asked`), so main logs no second asker and freezes for an
//! approved one. A quit the system asks for (⌘Q handled by macOS, the Dock's Quit, a logout: Tauri's `ExitRequested`)
//! is logged here too, as the `shell` asker, when it starts a quit nobody logged (`system_ask`), where main's
//! `before-quit` listener wrote it before. The hang watchdog's steps for the quit's teardown and settle (main's
//! `markMainStep` in `app-quit.ts` before) are marked here when the step is sent and when its answer arrives.
//!
//! A committed quit is bounded: the first `teardown` sent starts a countdown (`FORCE_EXIT_AFTER`, main's
//! `quit-watchdog.ts` before). From there nothing may keep the process alive: a wedged teardown (a sidecar that never
//! exits, a stuck socket close) leaves the windows gone but the process running, and the updater's swap helper
//! (relaunch mode) or installer (NSIS) waits for this process to exit before it replaces the bundle, so the update
//! never applies. When the countdown runs out before the quit ended, the line main's watchdog wrote goes to
//! `gui-runtime.jsonl`, Node is sent the `forced` step (its forced-exit hooks, the relaunch swap among them, then
//! `app.exit(0)`), and a Node that has not asked for the exit `FORCED_GRACE` later is ended by the shell itself.
//! The same idea as Orca's `update-install-exit-watchdog.ts` (MIT), reimplemented.

use crate::native_services::watchdog;
use crate::wire::WireError;
use crate::{lifecycle, log, native_sink};
use serde_json::{Value, json};
use std::sync::atomic::Ordering;
use std::sync::{Mutex, mpsc};
use std::time::Duration;

/// Long enough for a healthy teardown (sidecars get their SIGTERM grace), short enough that an update is not stranded.
pub const FORCE_EXIT_AFTER: Duration = Duration::from_secs(30);
/// How long Node has, after the `forced` step was sent, to run its hooks and ask `app.exit` before the shell ends.
const FORCED_GRACE: Duration = Duration::from_secs(5);

#[derive(Debug, PartialEq)]
pub enum Admission {
    Ask,
    Approved,
}

/// Result of starting the setup, including a requested elevation.
#[cfg(any(windows, test))]
#[derive(Debug, PartialEq)]
pub enum Receipt {
    Started {
        pid: u32,
    },
    Failed {
        message: String,
        code: Option<String>,
    },
}

#[cfg(test)]
fn parse(params: &Value) -> Result<Admission, &'static str> {
    Ok(match (params["intent"].as_str(), params.get("receipt")) {
        (Some("ask"), None) => Admission::Ask,
        (Some("approved"), None) => Admission::Approved,
        _ => return Err("invalid quit intent"),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Before,
    Confirm,
    Finalize,
    Teardown,
    Close,
    Will,
    Settle,
    Exit,
    /// The committed quit outlived `FORCE_EXIT_AFTER`: Node runs its forced-exit hooks and calls `app.exit(0)`.
    Forced,
}

impl Step {
    fn name(self) -> &'static str {
        match self {
            Step::Before => "before",
            Step::Confirm => "confirm",
            Step::Finalize => "finalize",
            Step::Teardown => "teardown",
            Step::Close => "close",
            Step::Will => "will",
            Step::Settle => "settle",
            Step::Exit => "exit",
            Step::Forced => "forced",
        }
    }
}

#[derive(Debug)]
pub struct Hook {
    step: Step,
    update: bool,
    code: Option<i32>,
    ticket: u64,
    /// The shell asked for this quit (`approved`: without a confirmation) since the last step was sent.
    asked: Option<bool>,
}

impl Hook {
    fn params(&self) -> Value {
        let mut params = json!({"step":self.step.name(),"update":self.update});
        if let Some(code) = self.code {
            params["code"] = json!(code);
        }
        if let Some(approved) = self.asked {
            params["asked"] = json!({"approved":approved});
        }
        params
    }
}

/// How far the quit has committed. A level is entered when its step is sent, so a retry never sends it again.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Stage {
    #[default]
    Open,
    Approved,
    Finalized,
    TornDown {
        update: bool,
    },
    /// `app.exit` or Node's end: nothing runs again.
    Ended,
}

enum Reply {
    Go,
    Veto,
    Settled(i32),
}

/// `None`: an error or a shape the step does not answer with.
fn reply(step: Step, result: &Result<Value, WireError>) -> Option<Reply> {
    let value = result.as_ref().ok()?;
    match step {
        Step::Before | Step::Confirm | Step::Close | Step::Will => value
            .as_bool()
            .map(|go| if go { Reply::Go } else { Reply::Veto }),
        Step::Finalize | Step::Teardown | Step::Exit | Step::Forced => {
            value.is_null().then_some(Reply::Go)
        }
        Step::Settle => match value.as_i64() {
            Some(code @ (0 | 1)) => Some(Reply::Settled(code as i32)),
            _ => None,
        },
    }
}

#[derive(Default)]
pub struct Chain {
    stage: Stage,
    installer_pending: bool,
    /// The one step whose answer is current.
    running: Option<(u64, Step)>,
    tickets: u64,
    /// An ask of the shell's own not yet told to Node: the next step sent carries it (`Hook::asked`).
    asked: Option<bool>,
    /// The force-exit countdown started (once per run), with whether it was for an update.
    watchdog: Option<bool>,
}

impl Chain {
    /// A quit the shell asked for itself: as [`Chain::admit`], and the next step sent tells Node, approved when any
    /// ask since the last step was. A step already running hands it to the one after it.
    pub fn admit_asked(&mut self, admission: Admission) -> Option<Hook> {
        if self.stage != Stage::Ended {
            let approved = admission == Admission::Approved;
            self.asked = Some(self.asked.unwrap_or(false) || approved);
        }
        self.admit(admission)
    }

    pub fn admit(&mut self, admission: Admission) -> Option<Hook> {
        if self.stage == Stage::Ended {
            log::log(
                "quit.ignored",
                json!({"admission":format!("{admission:?}")}),
            );
            return None;
        }
        match admission {
            Admission::Ask => self.start(),
            Admission::Approved => {
                if self.stage == Stage::Open {
                    self.stage = Stage::Approved;
                }
                match self.running {
                    // The open confirmation no longer decides; its answer arrives stale.
                    Some((_, Step::Confirm)) => Some(self.commit(Stage::Finalized, Step::Finalize)),
                    _ => self.start(),
                }
            }
        }
    }

    #[cfg(any(windows, test))]
    pub fn begin_installer(&mut self) -> bool {
        if self.installer_pending || matches!(self.stage, Stage::Ended | Stage::TornDown { .. }) {
            return false;
        }
        self.installer_pending = true;
        // A late answer to a step already sent must not start ordinary teardown.
        self.running = None;
        true
    }

    #[cfg(any(windows, test))]
    fn installer_receipt(&mut self, receipt: Receipt) -> Option<Hook> {
        let receipt = match receipt {
            Receipt::Started { pid } => json!({"kind":"started","pid":pid}),
            Receipt::Failed { message, code } => {
                json!({"kind":"failed","message":message,"code":code})
            }
        };
        log::log(
            "quit.installerReceipt",
            json!({"receipt":receipt,"admitted":self.installer_pending}),
        );
        if !std::mem::take(&mut self.installer_pending) {
            return None;
        }
        Some(self.commit(Stage::TornDown { update: true }, Step::Teardown))
    }

    /// A system ask now starts a quit nobody logged: no quit is committed, none runs and no install's quit is
    /// pending (main logged that one as the update's). Main's `before-quit` wrote the `shell` asker on the same terms.
    fn shell_line_due(&self) -> bool {
        self.stage == Stage::Open && self.running.is_none() && !self.installer_pending
    }

    pub fn ordinary_teardown(&self) -> bool {
        self.stage == Stage::TornDown { update: false }
    }

    pub fn answer(&mut self, ticket: u64, result: Result<Value, WireError>) -> Option<Hook> {
        let step = match self.running {
            Some((current, step)) if current == ticket => step,
            _ => return None,
        };
        self.running = None;
        let code = match reply(step, &result) {
            Some(Reply::Go) => None,
            Some(Reply::Settled(code)) => Some(code),
            Some(Reply::Veto) => {
                log::log("quit.vetoed", json!({"step":step.name()}));
                return None;
            }
            None => {
                log::log(
                    "quit.fault",
                    json!({"step":step.name(),"answer":format!("{result:?}")}),
                );
                return None;
            }
        };
        Some(match (step, self.stage) {
            (Step::Before, Stage::Open) => self.issue(Step::Confirm, None),
            (Step::Before, Stage::Approved) | (Step::Confirm, _) => {
                self.commit(Stage::Finalized, Step::Finalize)
            }
            (Step::Before, Stage::Finalized) | (Step::Finalize, _) => {
                self.commit(Stage::TornDown { update: false }, Step::Teardown)
            }
            (Step::Teardown, Stage::TornDown { update: true }) => self.issue(Step::Before, None),
            (Step::Before | Step::Teardown, _) => self.issue(Step::Close, None),
            (Step::Close, _) => self.issue(Step::Will, None),
            (Step::Will, _) => self.issue(Step::Settle, None),
            (Step::Settle, _) => self.issue(Step::Exit, code),
            (Step::Exit, _) => {
                self.stage = Stage::Ended;
                return None;
            }
            // Node asked `app.exit` before it answered, which ended the chain.
            (Step::Forced, _) => return None,
        })
    }

    /// `app.exit` was asked for or Node is gone: outstanding answers and later requests are dropped.
    pub fn terminate(&mut self) {
        self.stage = Stage::Ended;
        self.running = None;
        self.installer_pending = false;
    }

    /// A `teardown` was sent: true when this starts the force-exit countdown. A later teardown (none is sent twice,
    /// but an update's after an ordinary one's veto) keeps the first countdown, so it is never extended.
    fn arm(&mut self, update: bool) -> bool {
        if self.watchdog.is_some() {
            return false;
        }
        self.watchdog = Some(update);
        true
    }

    /// The countdown ran out: the `forced` step, unless the quit already ended. The step still running (the wedged
    /// one) is no longer current, so its late answer is dropped.
    fn expire(&mut self) -> Option<Hook> {
        self.watchdog?;
        if self.stage == Stage::Ended {
            return None;
        }
        Some(self.issue(Step::Forced, None))
    }

    /// The quit is committed (Node's `quitApproved`): a Dock click no longer opens or restores a window, and closing the
    /// last window lets it close.
    pub fn approved(&self) -> bool {
        self.stage != Stage::Open
    }

    /// A request while a step runs joins it; one while an install is pending is that install's quit.
    fn start(&mut self) -> Option<Hook> {
        if self.running.is_some() || self.installer_pending {
            return None;
        }
        Some(self.issue(Step::Before, None))
    }

    fn commit(&mut self, stage: Stage, step: Step) -> Hook {
        self.stage = stage;
        self.issue(step, None)
    }

    fn issue(&mut self, step: Step, code: Option<i32>) -> Hook {
        self.tickets += 1;
        self.running = Some((self.tickets, step));
        Hook {
            step,
            update: self.stage == Stage::TornDown { update: true },
            code,
            ticket: self.tickets,
            asked: self.asked.take(),
        }
    }
}

pub fn admit(chain: &'static Mutex<Chain>, admission: Admission) {
    let hook = chain.lock().expect("quit chain").admit(admission);
    send(chain, hook);
}

#[cfg(windows)]
pub fn installer_finished(receipt: Receipt) {
    let chain = &crate::runtime().quit;
    let hook = chain.lock().expect("quit chain").installer_receipt(receipt);
    send(chain, hook);
}

/// A quit a person asked for from the app menu, the tray or the last window's close (`asker`): logged, then the chain
/// asks as for ⌘Q.
pub fn ask(asker: &str) {
    asked(asker, &json!({}), Admission::Ask);
}

/// A quit the system asked for (Tauri's `ExitRequested` with no code: ⌘Q handled by macOS, the Dock's Quit, a logout).
/// One that starts a quit nobody logged is written as the `shell` asker; one that joins a running or committed quit
/// writes nothing.
pub fn system_ask() {
    let chain = &crate::runtime().quit;
    if chain.lock().expect("quit chain").shell_line_due() {
        asked("shell", &json!({}), Admission::Ask);
    } else {
        admit(chain, Admission::Ask);
    }
}

/// A quit the shell starts itself (`asker`; `ask`: main's `QuitAsk`, `{relaunch?, detail?}`): who asked is written to
/// `gui-runtime.jsonl` (main's `app-quit` line, which main wrote on `app.quitAsked`) before the chain's step is sent,
/// and that step tells Node (`asked`): an approved one (a restart dialog's "Restart now", a signal) freezes main's state
/// before its listeners run, and its `before-quit` writes no `shell` asker.
pub fn asked(asker: &str, ask: &Value, admission: Admission) {
    native_sink::write_runtime_line(asked_report(asker, ask));
    let chain = &crate::runtime().quit;
    let hook = chain.lock().expect("quit chain").admit_asked(admission);
    send(chain, hook);
}

/// Main's `quitAskedReport` (`src/main/quit-log.ts`) for the askers the shell has.
fn asked_report(asker: &str, ask: &Value) -> Value {
    let who = match asker {
        "command" => "the quit command",
        "app-menu" => "the app menu's Quit",
        "tray" => "the tray menu's Quit",
        "last-window" => "closing the last window",
        "restart-prompt" => "the restart prompt",
        "crash-recovery" => "the window crash prompt",
        "signal" => "a signal",
        "shell" => "the shell (Dock Quit, logout or the system)",
        other => other,
    };
    let relaunch = ask["relaunch"] == true;
    let detail = ask["detail"].as_str().filter(|detail| !detail.is_empty());
    let what = if relaunch { "Relaunch" } else { "Quit" };
    let mut details = json!({"asker":asker,"relaunch":relaunch});
    let message = match detail {
        Some(detail) => {
            details["detail"] = json!(detail);
            format!("{what} asked by {who} ({detail})")
        }
        None => format!("{what} asked by {who}"),
    };
    json!({"source":"app-quit","message":message,"details":details})
}

fn send(chain: &'static Mutex<Chain>, hook: Option<Hook>) {
    let Some(hook) = hook else {
        return;
    };
    let (ticket, step, update) = (hook.ticket, hook.step, hook.update);
    if let Some((phase, label)) = sent_mark(step, update) {
        watchdog::mark(phase, label);
    }
    // Node's teardown destroyed its tray; the shell's goes at the same step.
    if hook.step == Step::Teardown {
        crate::tray::remove();
        if chain.lock().expect("quit chain").arm(hook.update) {
            force_exit_after(chain, hook.update);
        }
    }
    native_sink::request("app.quitHook", hook.params(), None, move |result| {
        if let Some((phase, label)) = answered_mark(step, update, &result) {
            watchdog::mark(phase, label);
        }
        let next = chain.lock().expect("quit chain").answer(ticket, result);
        send(chain, next);
    });
}

/// A native boot has no shim listeners. Keep its effects behind the same tickets as the hosted
/// path. In particular, never block the UI thread that has to show the dialog and close windows.
pub(crate) fn native_hook(params: Value, answer: native_sink::Answer) -> native_sink::RequestRoute {
    std::thread::spawn(move || answer(native_step(&params)));
    native_sink::RequestRoute::Handled
}

type Pending = Result<crate::core_ipc::PendingCall, Value>;

fn receipt(method: &str, pending: Pending, timeout: Option<Duration>) -> Result<Value, WireError> {
    pending
        .and_then(|call| match timeout {
            Some(limit) => call.wait_for(limit),
            None => call.wait(),
        })
        .map(Option::unwrap_or_default)
        .map_err(|error| {
            log::log("quit.core_failed", json!({"method":method,"error":error}));
            WireError::new(
                error["code"].as_str().unwrap_or("failed"),
                error["message"]
                    .as_str()
                    .unwrap_or("The core did not answer"),
            )
        })
}

/// Begin stopping service owners before closing their windows. The terminal worker must still
/// be alive for its final checkpoint. A tab release after this point preserves its history.
struct Stops {
    services: Pending,
    sidecars: Pending,
}

static STOPS: Mutex<Option<Stops>> = Mutex::new(None);

impl Stops {
    fn start(mut call: impl FnMut(&'static str, Value) -> Pending) -> Self {
        let services = call("desktop.teardown", json!({}));
        // Bounded and best-effort, as saveTerminalsForQuit in terminal/history.ts.
        let _ = receipt(
            "terminal.saveForQuit",
            call("terminal.saveForQuit", json!({})),
            Some(Duration::from_secs(4)),
        );
        let sidecars = call("sidecar.stopAll", json!({"boundMs":12_000}));
        Self { services, sidecars }
    }

    /// All receipts matter. Even a failed stop must leave the stores their last flush.
    fn settle(self, flush: impl FnOnce() -> Pending) -> i32 {
        let services = receipt(
            "desktop.teardown",
            self.services,
            Some(Duration::from_secs(8)),
        );
        let sidecars = receipt(
            "sidecar.stopAll",
            self.sidecars,
            Some(Duration::from_secs(17)),
        );
        let stores = receipt("desktop.settle", flush(), Some(Duration::from_secs(5)));
        i32::from(services.is_err() || sidecars.is_err() || stores.is_err())
    }
}

/// Both launches can assess work from the current pool. Declining the dialog
/// must leave terminal wiring, the launchers and the app entirely untouched.
pub(crate) fn confirm_removal() -> Result<Value, WireError> {
    let check = receipt(
        "desktop.quitCheck",
        crate::core_ipc::call_method(
            "desktop.quitCheck",
            json!({"file":crate::core_ipc::prefs_file()}),
        ),
        Some(Duration::from_secs(5)),
    )?;
    if allow_quit(Ok(check), confirm)? {
        Ok(json!(crate::runtime().packaged))
    } else {
        Ok(Value::Null)
    }
}

/// The launcher's owner alone checks its marker and removes the files it wrote.
/// Run off the UI thread: both the file work and the Windows installer can block.
pub(crate) fn remove(params: &Value) -> Result<Value, WireError> {
    let removed = receipt(
        "control.removeCli",
        crate::core_ipc::call_method("control.removeCli", json!({"dirs":params["dirs"]})),
        Some(Duration::from_secs(30)),
    )?;
    let count = removed
        .as_array()
        .ok_or_else(|| WireError::invalid("invalid launcher receipt"))?
        .len();
    let terminal = &params["terminal"];
    let app = remove_installation();
    native_sink::write_runtime_line(json!({
        "source":"app-quit", "message":"remove from this computer",
        "details":{"removed":count,"app":app,"terminal":terminal},
    }));
    Ok(json!({"removed":removed,"app":app,"terminal":terminal}))
}

fn remove_installation() -> &'static str {
    if !crate::runtime().packaged {
        return "none";
    }
    #[cfg(target_os = "macos")]
    if let Some(bundle) = std::env::current_exe()
        .ok()
        .and_then(|exe| shell_core::startup::mac_bundle_path(&exe))
    {
        crate::ui::run(move || {
            let _ = crate::core_shell::run("shell.revealPath", &json!({"path":bundle}));
        });
        return "finder";
    }
    #[cfg(windows)]
    if let Ok(exe) = std::env::current_exe()
        && crate::update_setup::start(&exe.with_file_name("Uninstall Momo.exe"), &[]).is_ok()
    {
        return "uninstaller";
    }
    "none"
}

fn native_step(params: &Value) -> Result<Value, WireError> {
    use crate::core_ipc::call_method;
    match params["step"].as_str() {
        Some("before") => Ok(json!(true)),
        Some("confirm") => {
            let check = receipt(
                "desktop.quitCheck",
                call_method(
                    "desktop.quitCheck",
                    json!({"file":crate::core_ipc::prefs_file()}),
                ),
                Some(Duration::from_secs(5)),
            );
            allow_quit(check, confirm).map(Value::Bool)
        }
        Some("finalize") => {
            // Questions may require the person. No watchdog until the first teardown. On a
            // failure the worktree is retained and the committed quit still progresses.
            let _ = receipt(
                "desktop.finalize",
                call_method("desktop.finalize", json!({})),
                None,
            );
            Ok(Value::Null)
        }
        Some("teardown") => {
            let stops = Stops::start(call_method);
            *STOPS.lock().expect("quit stops") = Some(stops);
            Ok(Value::Null)
        }
        Some("close") => Ok(json!(close_windows())),
        Some("will") => {
            if let Some(launch) = crate::LAUNCH.get() {
                launch
                    .lock()
                    .expect("launch protection")
                    .apply("stable", &Value::Null);
            }
            Ok(json!(true))
        }
        Some("settle") => {
            crate::window_state::flush(Duration::from_secs(2));
            let stops = STOPS.lock().expect("quit stops").take();
            Ok(json!(stops.map_or(1, |s| {
                s.settle(|| call_method("desktop.settle", json!({})))
            })))
        }
        Some("exit" | "forced") => {
            let code = match (params["step"].as_str(), params["code"].as_i64()) {
                (Some("forced"), _) | (_, Some(0)) => 0,
                (_, Some(1)) => 1,
                _ => return Err(WireError::invalid("invalid exit code")),
            };
            if !lifecycle::EXITING.swap(true, Ordering::SeqCst) {
                crate::runtime()
                    .quit
                    .lock()
                    .expect("quit chain")
                    .terminate();
                native_sink::write_runtime_line_blocking(
                    json!({
                        "source":"app-quit",
                        "message":format!("Exiting with code {code}"),
                        "details":{"end":true, "code":code},
                    }),
                    Duration::from_secs(2),
                );
                // Preview and its gateway settle before the owner ends the core and its children.
                crate::exit_after_preview(code, None);
            }
            Ok(Value::Null)
        }
        _ => Err(WireError::invalid("unknown quit step")),
    }
}

fn allow_quit(
    check: Result<Value, WireError>,
    ask: impl FnOnce(&Value) -> bool,
) -> Result<bool, WireError> {
    let check = match check {
        // A failed start must not trap the person in the app. A core that ended took its
        // lanes with it. A timeout on a live core has no such guarantee.
        Err(error) if error.code == "core_exited" => return Ok(true),
        other => other?,
    };
    match check.get("confirm") {
        Some(Value::Null) => Ok(true),
        Some(reason) if reason == "running work" && check["risk"].is_object() => {
            Ok(ask(&check["risk"]))
        }
        _ => Err(WireError::invalid("invalid quit risk")),
    }
}

fn confirm_options(lang: crate::labels::Lang, risk: &Value) -> Value {
    use crate::labels::{fill, text};
    let count = |key: &str| risk[key].as_u64().unwrap_or_default().to_string();
    let detail = fill(
        lang,
        "quit.workingBody",
        &[
            ("working", &count("workingTabs")),
            ("total", &count("totalTabs")),
            ("windows", &count("workingWindows")),
        ],
    );
    json!({
        "type":"warning",
        "buttons":[text(lang,"quit.quitAnyway"),text(lang,"quit.keepWorking")],
        "defaultId":1,"cancelId":1,"message":text(lang,"quit.workingTitle"),"detail":detail,
    })
}

fn confirm(risk: &Value) -> bool {
    let options = confirm_options(crate::tray::language(), risk);
    let (send, receive) = mpsc::channel();
    crate::ui::run(move || {
        let owner = crate::entry::target(&crate::entry::app_windows());
        crate::native_chrome::dialog::handle(crate::host::Call::local(
            "dialog.messageBox",
            json!({"winId":owner,"options":options}),
            move |reply| {
                let _ = send.send(reply.is_ok_and(|(box_result, _)| box_result["response"] == 0));
            },
        ));
    });
    receive.recv().unwrap_or(false)
}

fn close_windows() -> bool {
    let mut windows: Vec<_> = crate::runtime()
        .registry
        .lock()
        .expect("registry")
        .app_documents()
        .filter_map(|page| page.win)
        .collect();
    windows.sort_unstable();
    for win in windows {
        let (send, receive) = mpsc::channel();
        let call =
            crate::host::Call::local("win.op", json!({"winId":win,"op":"close"}), move |reply| {
                let _ = send.send(reply);
            });
        // Reuse the UI close: save geometry, close Preview children and detach the native page.
        crate::ui::run(move || crate::dispatch_ui(call));
        match receive.recv() {
            Ok(Ok(_)) => {}
            Ok(Err(error)) if matches!(error.code.as_str(), "gone" | "closing") => {}
            _ => return false,
        }
    }
    true
}

/// The watchdog step marked as `step` is sent: what main is about to run that could block.
fn sent_mark(step: Step, update: bool) -> Option<(&'static str, &'static str)> {
    match step {
        Step::Teardown if update => Some(("update", "installer started: teardown")),
        Step::Teardown => Some(("quit", "teardown")),
        Step::Settle => Some(("quit", "will-quit: waiting for omps, schedules and core")),
        _ => None,
    }
}

/// The watchdog step marked as `step`'s answer arrives: an update's teardown returned, or how the last stops went.
fn answered_mark(
    step: Step,
    update: bool,
    result: &Result<Value, WireError>,
) -> Option<(&'static str, &'static str)> {
    let value = result.as_ref().ok()?;
    match step {
        Step::Teardown if update && value.is_null() => {
            Some(("update", "teardown-done: closing windows for the installer"))
        }
        Step::Settle => match value.as_i64() {
            Some(0) => Some(("quit", "omps exited, schedules saved, core stopped")),
            Some(1) => Some(("quit", "last stops failed")),
            _ => None,
        },
        _ => None,
    }
}

/// The countdown of a committed quit (the module's doc). Its thread never holds the process: the exit ends it.
fn force_exit_after(chain: &'static Mutex<Chain>, update: bool) {
    std::thread::spawn(move || {
        std::thread::sleep(FORCE_EXIT_AFTER);
        if lifecycle::EXITING.load(Ordering::SeqCst) {
            return;
        }
        let Some(hook) = chain.lock().expect("quit chain").expire() else {
            return;
        };
        native_sink::write_runtime_line(forced_report(update, FORCE_EXIT_AFTER));
        log::log("quit.forced", json!({"update":update}));
        send(chain, Some(hook));
        std::thread::sleep(FORCED_GRACE);
        if lifecycle::EXITING.swap(true, Ordering::SeqCst) {
            return;
        }
        log::log("quit.forcedByShell", json!({"update":update}));
        chain.lock().expect("quit chain").terminate();
        crate::exit_after_preview(0, None);
    });
}

/// Main's watchdog line (`background-task`): a committed quit is wedged, not failed, so the exit code stays clean.
fn forced_report(update: bool, after: Duration) -> Value {
    let reason = if update { "update" } else { "quit" };
    let timeout_ms = after.as_millis() as u64;
    json!({
        "source":"background-task",
        "message":format!("Shutdown did not finish within {timeout_ms}ms of committing the {reason}; forcing exit"),
        "details":{"watchdog":"quit","reason":reason,"timeoutMs":timeout_ms},
    })
}

#[cfg(test)]
mod tests {
    use super::Step::*;
    use super::*;

    fn yes(step: Step) -> Value {
        match step {
            Before | Confirm | Close | Will => json!(true),
            Settle => json!(0),
            Finalize | Teardown | Exit | Forced => Value::Null,
        }
    }

    /// Answers every step with `yes` and returns what was sent.
    fn drive(chain: &mut Chain, mut hook: Option<Hook>) -> Vec<(Step, bool)> {
        let mut sent = Vec::new();
        while let Some(current) = hook {
            sent.push((current.step, current.update));
            hook = chain.answer(current.ticket, Ok(yes(current.step)));
        }
        sent
    }

    fn until(chain: &mut Chain, admission: Admission, target: Step) -> Hook {
        let mut hook = chain.admit(admission).expect("a quit starts");
        while hook.step != target {
            let answer = yes(hook.step);
            hook = chain
                .answer(hook.ticket, Ok(answer))
                .expect("the quit goes on");
        }
        hook
    }

    fn steps(update: bool, list: &[Step]) -> Vec<(Step, bool)> {
        list.iter().map(|step| (*step, update)).collect()
    }

    const AFTER_TEARDOWN: [Step; 5] = [Before, Close, Will, Settle, Exit];

    #[test]
    fn only_a_live_risk_prompts_and_a_missing_answer_is_not_consent() {
        let no_dialog = |_: &Value| panic!("unexpected dialog");
        assert_eq!(allow_quit(Ok(json!({"confirm":null})), no_dialog), Ok(true));
        assert_eq!(
            allow_quit(Err(WireError::new("core_exited", "gone")), no_dialog),
            Ok(true)
        );
        assert!(allow_quit(Err(WireError::new("timeout", "late")), no_dialog).is_err());
        assert!(allow_quit(Ok(json!({})), no_dialog).is_err());
        for yes in [false, true] {
            let check = json!({"confirm":"running work","risk":{"workingTabs":3}});
            assert_eq!(
                allow_quit(Ok(check), |risk| {
                    assert_eq!(risk["workingTabs"], 3);
                    yes
                }),
                Ok(yes)
            );
        }
    }

    #[test]
    fn native_confirmation_defaults_to_keep_working_and_names_the_risk() {
        use crate::labels::Lang;
        let risk = json!({"workingTabs":2,"totalTabs":3,"workingWindows":1});
        for lang in [Lang::En, Lang::Ko] {
            let options = confirm_options(lang, &risk);
            assert_eq!(options["defaultId"], 1);
            assert_eq!(options["cancelId"], 1);
            assert_eq!(
                options["buttons"][1],
                crate::labels::text(lang, "quit.keepWorking")
            );
            let body = options["detail"].as_str().unwrap();
            assert!(!body.contains('{'));
            assert!(["1", "2", "3"].iter().all(|number| body.contains(number)));
        }
    }

    #[test]
    fn native_teardown_checkpoints_before_stopping_lanes_and_flushes_after_failures() {
        for failed in [
            None,
            Some("desktop.teardown"),
            Some("sidecar.stopAll"),
            Some("desktop.settle"),
        ] {
            let mut calls = Vec::new();
            let mut call = |method: &'static str, params: Value| {
                calls.push(method);
                if method == "sidecar.stopAll" {
                    assert_eq!(params["boundMs"], 12_000);
                }
                if Some(method) == failed {
                    return Err(json!({"code":"test","message":"shutdown failed"}));
                }
                Ok(crate::core_ipc::PendingCall::answered(Ok(Some(
                    Value::Null,
                ))))
            };
            let stops = Stops::start(&mut call);
            let code = stops.settle(|| call("desktop.settle", json!({})));
            assert_eq!(code, i32::from(failed.is_some()));
            assert_eq!(
                calls,
                [
                    "desktop.teardown",
                    "terminal.saveForQuit",
                    "sidecar.stopAll",
                    "desktop.settle"
                ]
            );
        }
    }

    #[test]
    fn native_hook_answers_once_and_rejects_malformed_exit() {
        let (send, receive) = mpsc::channel();
        assert!(matches!(
            native_hook(
                json!({"step":"before"}),
                Box::new(move |reply| send.send(reply).unwrap())
            ),
            native_sink::RequestRoute::Handled
        ));
        assert_eq!(receive.recv().unwrap(), Ok(json!(true)));
        assert!(receive.recv().is_err());
        assert!(native_step(&json!({"step":"exit","code":2})).is_err());
        assert!(native_step(&json!({"step":"unknown"})).is_err());
    }

    #[test]
    fn an_asked_quit_runs_every_step_once_in_order() {
        let mut chain = Chain::default();
        let first = chain.admit(Admission::Ask);
        assert_eq!(
            drive(&mut chain, first),
            steps(
                false,
                &[
                    Before, Confirm, Finalize, Teardown, Close, Will, Settle, Exit
                ]
            )
        );
        assert!(
            chain.admit(Admission::Ask).is_none(),
            "an ended quit starts nothing"
        );
    }

    #[test]
    fn an_approved_quit_skips_the_confirmation() {
        let mut chain = Chain::default();
        let first = chain.admit(Admission::Approved);
        assert_eq!(
            drive(&mut chain, first),
            steps(
                false,
                &[Before, Finalize, Teardown, Close, Will, Settle, Exit]
            )
        );
    }

    #[test]
    fn the_settle_code_is_the_exit_code() {
        let mut chain = Chain::default();
        let settle = until(&mut chain, Admission::Approved, Settle);
        let exit = chain
            .answer(settle.ticket, Ok(json!(1)))
            .expect("exit follows");
        assert_eq!(
            exit.params(),
            json!({"step":"exit","update":false,"code":1})
        );
    }

    #[test]
    fn approval_during_the_confirmation_goes_on_and_drops_its_late_answer() {
        let mut chain = Chain::default();
        let confirm = until(&mut chain, Admission::Ask, Confirm);
        let finalize = chain.admit(Admission::Approved).expect("approval goes on");
        assert_eq!(finalize.step, Finalize);
        assert!(chain.answer(confirm.ticket, Ok(json!(false))).is_none());
        assert!(chain.answer(confirm.ticket, Ok(json!(true))).is_none());
        let next = chain.answer(finalize.ticket, Ok(Value::Null));
        assert_eq!(
            drive(&mut chain, next),
            steps(false, &[Teardown, Close, Will, Settle, Exit])
        );
    }

    #[test]
    fn requests_while_a_step_runs_join_it_and_an_answer_counts_once() {
        let mut chain = Chain::default();
        let before = chain.admit(Admission::Ask).expect("a quit starts");
        assert!(chain.admit(Admission::Ask).is_none());
        let confirm = chain
            .answer(before.ticket, Ok(json!(true)))
            .expect("confirm follows");
        assert!(chain.answer(before.ticket, Ok(json!(true))).is_none());
        assert_eq!(
            chain
                .answer(confirm.ticket, Ok(json!(true)))
                .map(|h| h.step),
            Some(Finalize)
        );
    }

    #[test]
    fn a_declined_confirmation_commits_nothing() {
        let mut chain = Chain::default();
        let confirm = until(&mut chain, Admission::Ask, Confirm);
        assert!(chain.answer(confirm.ticket, Ok(json!(false))).is_none());
        let first = chain.admit(Admission::Ask);
        assert_eq!(
            drive(&mut chain, first)[..2],
            steps(false, &[Before, Confirm])[..]
        );
    }

    #[test]
    fn a_window_veto_keeps_the_teardown_and_the_retry_resumes_at_close() {
        let mut chain = Chain::default();
        let close = until(&mut chain, Admission::Ask, Close);
        assert!(chain.answer(close.ticket, Ok(json!(false))).is_none());
        let retry = chain.admit(Admission::Ask);
        assert_eq!(drive(&mut chain, retry), steps(false, &AFTER_TEARDOWN));
    }

    #[test]
    fn a_pending_install_fences_a_running_finalize_and_its_receipt_runs_the_update_order() {
        let mut chain = Chain::default();
        let finalize = until(&mut chain, Admission::Ask, Finalize);
        assert!(chain.begin_installer());
        assert!(
            chain.answer(finalize.ticket, Ok(Value::Null)).is_none(),
            "no ordinary teardown"
        );
        assert!(chain.admit(Admission::Ask).is_none());
        assert!(chain.admit(Admission::Approved).is_none());
        let teardown = chain.installer_receipt(Receipt::Started { pid: 42 });
        assert_eq!(
            drive(&mut chain, teardown),
            steps(true, &[Teardown, Before, Close, Will, Settle, Exit])
        );
    }

    #[test]
    fn a_failed_first_launch_still_quits_without_confirmation() {
        let mut chain = Chain::default();
        let before = chain.admit(Admission::Ask).expect("a quit starts");
        assert!(chain.begin_installer());
        assert!(chain.answer(before.ticket, Ok(json!(true))).is_none());
        let failed = Receipt::Failed {
            message: "denied".into(),
            code: Some("EACCES".into()),
        };
        let teardown = chain.installer_receipt(failed);
        assert_eq!(
            drive(&mut chain, teardown),
            steps(true, &[Teardown, Before, Close, Will, Settle, Exit])
        );
    }

    #[test]
    fn a_receipt_without_an_admitted_install_changes_nothing() {
        let mut chain = Chain::default();
        let before = chain.admit(Admission::Ask).expect("a quit starts");
        assert!(
            chain
                .installer_receipt(Receipt::Started { pid: 7 })
                .is_none()
        );
        let next = chain.answer(before.ticket, Ok(json!(true)));
        assert_eq!(next.map(|h| h.step), Some(Confirm));

        let mut chain = Chain::default();
        assert!(chain.begin_installer());
        let teardown = chain.installer_receipt(Receipt::Started { pid: 7 });
        assert_eq!(teardown.as_ref().map(|h| h.step), Some(Teardown));
        assert!(
            chain
                .installer_receipt(Receipt::Started { pid: 7 })
                .is_none()
        );
        assert!(!chain.begin_installer());
    }

    #[test]
    fn an_install_after_an_ordinary_teardown_cannot_unwind_it() {
        let mut chain = Chain::default();
        let teardown = until(&mut chain, Admission::Approved, Teardown);
        assert!(!chain.begin_installer());
        assert!(
            chain
                .installer_receipt(Receipt::Started { pid: 9 })
                .is_none()
        );
        let next = chain.answer(teardown.ticket, Ok(Value::Null));
        assert_eq!(
            drive(&mut chain, next),
            steps(false, &[Close, Will, Settle, Exit])
        );
    }

    #[test]
    fn an_update_quit_vetoed_after_teardown_retries_without_a_second_teardown() {
        let mut chain = Chain::default();
        assert!(chain.begin_installer());
        let teardown = chain
            .installer_receipt(Receipt::Started { pid: 3 })
            .expect("teardown");
        let before = chain
            .answer(teardown.ticket, Ok(Value::Null))
            .expect("before follows");
        assert_eq!((before.step, before.update), (Before, true));
        assert!(chain.answer(before.ticket, Ok(json!(false))).is_none());
        let retry = chain.admit(Admission::Ask);
        assert_eq!(drive(&mut chain, retry), steps(true, &AFTER_TEARDOWN));
    }

    #[test]
    fn errors_and_wrong_shapes_stop_the_quit() {
        let cases = [
            (Before, Ok(json!(1))),
            (Confirm, Ok(Value::Null)),
            (Finalize, Ok(json!(false))),
            (Teardown, Err(WireError::new("failed", "teardown threw"))),
            (Close, Ok(json!({}))),
            (Will, Ok(json!("true"))),
            (Settle, Ok(json!(2))),
            (Settle, Ok(json!(0.0))),
            (Settle, Ok(json!(true))),
            (Exit, Ok(json!(true))),
        ];
        for (step, answer) in cases {
            let mut chain = Chain::default();
            let hook = until(&mut chain, Admission::Ask, step);
            assert!(
                chain.answer(hook.ticket, answer).is_none(),
                "{step:?} stops"
            );
            assert!(
                chain.admit(Admission::Ask).is_some(),
                "{step:?} leaves a quit to retry"
            );
        }
    }

    #[test]
    fn the_end_drops_outstanding_answers_and_later_requests() {
        let mut chain = Chain::default();
        let before = chain.admit(Admission::Ask).expect("a quit starts");
        chain.terminate();
        assert!(chain.answer(before.ticket, Ok(json!(true))).is_none());
        assert!(chain.admit(Admission::Ask).is_none());
        assert!(chain.admit(Admission::Approved).is_none());
        assert!(!chain.begin_installer());
        assert!(
            chain
                .installer_receipt(Receipt::Started { pid: 1 })
                .is_none()
        );
    }

    #[test]
    fn the_shells_ask_reaches_node_on_the_next_step_once() {
        let mut chain = Chain::default();
        let before = chain.admit_asked(Admission::Ask).expect("a quit starts");
        assert_eq!(
            before.params(),
            json!({"step":"before","update":false,"asked":{"approved":false}})
        );
        let confirm = chain
            .answer(before.ticket, Ok(json!(true)))
            .expect("the confirmation follows");
        assert_eq!(confirm.params(), json!({"step":"confirm","update":false}));
    }

    #[test]
    fn an_approved_ask_while_a_step_runs_is_told_on_the_step_after_it() {
        let mut chain = Chain::default();
        let before = chain.admit_asked(Admission::Ask).expect("a quit starts");
        assert!(
            chain.admit_asked(Admission::Approved).is_none(),
            "it joins the running step"
        );
        let finalize = chain
            .answer(before.ticket, Ok(json!(true)))
            .expect("the approved quit goes on");
        assert_eq!(
            finalize.params(),
            json!({"step":"finalize","update":false,"asked":{"approved":true}})
        );
        let mut plain = Chain::default();
        let hook = plain.admit(Admission::Approved).expect("a quit starts");
        assert_eq!(hook.params(), json!({"step":"before","update":false}));
    }

    #[test]
    fn an_ended_quit_keeps_no_ask() {
        let mut chain = Chain::default();
        chain.terminate();
        assert!(chain.admit_asked(Admission::Approved).is_none());
        assert_eq!(chain.asked, None);
    }

    #[test]
    fn the_asked_line_is_mains() {
        assert_eq!(
            asked_report("tray", &json!({})),
            json!({"source":"app-quit","message":"Quit asked by the tray menu's Quit","details":{"asker":"tray","relaunch":false}})
        );
        assert_eq!(
            asked_report("crash-recovery", &json!({"relaunch":true})),
            json!({"source":"app-quit","message":"Relaunch asked by the window crash prompt","details":{"asker":"crash-recovery","relaunch":true}})
        );
        assert_eq!(
            asked_report("signal", &json!({"detail":"SIGTERM"})),
            json!({"source":"app-quit","message":"Quit asked by a signal (SIGTERM)","details":{"asker":"signal","relaunch":false,"detail":"SIGTERM"}})
        );
        for (asker, who) in [
            ("app-menu", "the app menu's Quit"),
            ("last-window", "closing the last window"),
            ("restart-prompt", "the restart prompt"),
        ] {
            assert_eq!(
                asked_report(asker, &json!({}))["message"],
                json!(format!("Quit asked by {who}"))
            );
        }
    }

    #[test]
    fn the_shell_asker_is_written_only_for_a_quit_nobody_logged() {
        let mut chain = Chain::default();
        assert!(
            chain.shell_line_due(),
            "an idle app: the system's ask starts the quit"
        );
        let before = chain.admit(Admission::Ask).expect("a quit starts");
        assert!(!chain.shell_line_due(), "it joins the running step");
        let confirm = chain
            .answer(before.ticket, Ok(json!(true)))
            .expect("confirm");
        assert!(chain.answer(confirm.ticket, Ok(json!(false))).is_none());
        assert!(chain.shell_line_due(), "a declined quit is asked again");

        let mut chain = Chain::default();
        until(&mut chain, Admission::Approved, Close);
        assert!(
            !chain.shell_line_due(),
            "a committed quit's own window closes"
        );

        let mut chain = Chain::default();
        assert!(chain.begin_installer());
        assert!(!chain.shell_line_due(), "the update's quit is main's");

        let mut chain = Chain::default();
        chain.terminate();
        assert!(!chain.shell_line_due());
        assert_eq!(
            asked_report("shell", &json!({})),
            json!({"source":"app-quit","message":"Quit asked by the shell (Dock Quit, logout or the system)","details":{"asker":"shell","relaunch":false}})
        );
    }

    #[test]
    fn the_watchdog_steps_are_mains() {
        assert_eq!(sent_mark(Teardown, false), Some(("quit", "teardown")));
        assert_eq!(
            sent_mark(Teardown, true),
            Some(("update", "installer started: teardown"))
        );
        assert_eq!(
            sent_mark(Settle, true),
            Some(("quit", "will-quit: waiting for omps, schedules and core"))
        );
        for step in [Before, Confirm, Finalize, Close, Will, Exit, Forced] {
            assert_eq!(sent_mark(step, false), None, "{step:?}");
        }
        assert_eq!(
            answered_mark(Teardown, true, &Ok(Value::Null)),
            Some(("update", "teardown-done: closing windows for the installer"))
        );
        assert_eq!(answered_mark(Teardown, false, &Ok(Value::Null)), None);
        assert_eq!(
            answered_mark(Teardown, true, &Err(WireError::new("failed", "threw"))),
            None
        );
        assert_eq!(
            answered_mark(Settle, false, &Ok(json!(0))),
            Some(("quit", "omps exited, schedules saved, core stopped"))
        );
        assert_eq!(
            answered_mark(Settle, false, &Ok(json!(1))),
            Some(("quit", "last stops failed"))
        );
        assert_eq!(answered_mark(Settle, false, &Ok(json!(2))), None);
        assert_eq!(answered_mark(Close, false, &Ok(json!(true))), None);
    }

    #[test]
    fn the_force_exit_countdown_starts_once_and_is_never_extended() {
        let mut chain = Chain::default();
        assert!(chain.expire().is_none(), "no countdown before a teardown");
        assert!(chain.arm(false));
        assert!(
            !chain.arm(true),
            "a later teardown keeps the first countdown"
        );
        assert_eq!(chain.watchdog, Some(false));
    }

    #[test]
    fn an_expired_countdown_sends_forced_and_drops_the_wedged_steps_answer() {
        let mut chain = Chain::default();
        let settle = until(&mut chain, Admission::Approved, Settle);
        assert!(chain.arm(false));
        let forced = chain.expire().expect("the quit has not ended");
        assert_eq!(forced.params(), json!({"step":"forced","update":false}));
        assert!(
            chain.answer(settle.ticket, Ok(json!(0))).is_none(),
            "the wedged step's late answer is stale"
        );
        assert!(chain.answer(forced.ticket, Ok(Value::Null)).is_none());
    }

    #[test]
    fn an_updates_forced_step_is_named_for_the_update() {
        let mut chain = Chain::default();
        assert!(chain.begin_installer());
        let teardown = chain
            .installer_receipt(Receipt::Started { pid: 1 })
            .expect("teardown");
        assert!(teardown.update);
        assert!(chain.arm(teardown.update));
        assert_eq!(
            chain.expire().expect("forced").params(),
            json!({"step":"forced","update":true})
        );
    }

    #[test]
    fn an_ended_quit_is_not_forced() {
        let mut chain = Chain::default();
        until(&mut chain, Admission::Approved, Close);
        assert!(chain.arm(false));
        chain.terminate();
        assert!(chain.expire().is_none());
    }

    #[test]
    fn the_forced_line_is_main_watchdogs() {
        assert_eq!(
            forced_report(true, FORCE_EXIT_AFTER),
            json!({
                "source":"background-task",
                "message":"Shutdown did not finish within 30000ms of committing the update; forcing exit",
                "details":{"watchdog":"quit","reason":"update","timeoutMs":30000},
            })
        );
        assert_eq!(
            forced_report(false, Duration::from_millis(5))["details"]["reason"],
            "quit"
        );
    }

    #[test]
    fn admissions_are_parsed_strictly() {
        assert_eq!(parse(&json!({"intent":"ask"})), Ok(Admission::Ask));
        assert_eq!(
            parse(&json!({"intent":"approved"})),
            Ok(Admission::Approved)
        );
        for bad in [
            json!(null),
            json!("ask"),
            json!({}),
            json!({"intent":"quit"}),
            json!({"intent":"ask","receipt":{"kind":"started","pid":1}}),
            json!({"intent":"installerPending"}),
            json!({"intent":"installerReceipt","receipt":{"kind":"started","pid":42}}),
            json!({"intent":"installerReceipt"}),
            json!({"intent":"installerReceipt","receipt":{"kind":"started"}}),
            json!({"intent":"installerReceipt","receipt":{"kind":"started","pid":0}}),
            json!({"intent":"installerReceipt","receipt":{"kind":"started","pid":-1}}),
            json!({"intent":"installerReceipt","receipt":{"kind":"started","pid":"1"}}),
            json!({"intent":"installerReceipt","receipt":{"kind":"started","pid":1,"code":"X"}}),
            json!({"intent":"installerReceipt","receipt":{"kind":"failed"}}),
            json!({"intent":"installerReceipt","receipt":{"kind":"failed","message":"no","code":1}}),
            json!({"intent":"installerReceipt","receipt":{"kind":"spawned","pid":1}}),
        ] {
            assert!(parse(&bad).is_err(), "{bad} is refused");
        }
    }
}
