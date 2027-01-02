//! Scheduled runs (was `ScheduleService` and `ompRunLauncher` of `src/main/schedules.ts`): the clock that starts a
//! schedule when it comes due, the journal (`schedules.json`) and the run logs, the routines' events and their loop
//! guard, the webhook key and its check, and the omp a run starts under the supervisor (`launch`). `engine` is the
//! state machine, `rules` what a schedule must keep and when it starts next; this file is their host: it reads the
//! clock, keeps the files and speaks to main.
//!
//! Main opens one service per journal (`schedules.open`, named by main) and is its typed client
//! (`src/main/schedules.ts`). It sends what the page, an agent or a trigger asks (`schedules.command`, `create`,
//! `fire`, `webhook`, `triggerFailed`, `prune`, `log`), one request after the other, so they are taken in the order
//! they were made. What only main has, the core asks for by an event and main answers by a request:
//!
//! - `schedules.reserve` `{service, ask, device, reservationId}` → `schedules.reserved`: whether a paired device has a model request
//!   left today (main's `PeerQuota`); `schedules.refund` `{service, charge}` gives one back that was not spent.
//! - `schedules.start` `{service, run, schedule, files, wake, charge?}` → `schedules.started`, then
//!   `schedules.ended`: main starts the run, because the omp, its environment and its extensions are main's to
//!   resolve (it hands them to `schedules.launch`) and a session's own wake-up is delivered by the control tools.
//!   `schedules.stop` `{service, run}` asks main to stop the run it started.
//! - After `schedules.routinesReady`, `routineAsk` → `routineAnswer` resolves a machine runner or a private
//!   mailbox login per poll. `routineSession` subscribes/unsubscribes stock facts (`routineActivity`).
//!   The core owns the source generations, all cursor writes, file watches, timers and acceptance of each event.
//! - `schedules.state` `{service, state}`: every change, which main keeps as the copy its synchronous readers read.
//! - `schedules.note` `{service, session, text}`: a quiet note main delivers into a session file (a wake-up that
//!   turned itself off). `schedules.resumed` is main telling the clock the computer woke.
//!
//! A schedule's precheck runs here, under the supervisor (`launch::precheck`), with the shell main handed over at
//! `schedules.open` (`shell`).
//!
//! A service that is still open when the core's input ends is closed then (`close_all`): its running runs read
//! stopped in the journal, as a quit recorded them. `schedules.closed` is the request main keeps open on a service;
//! its failure is how main learns the core died.
//!
//! The clock is the system's, read at every check; it also ages out what agents left (`Engine::prune`) as the journal
//! opens and hourly (`schedules.prune` asks for it at a given moment). A test's service is opened `manual`: then the
//! core keeps no timer, every request says what time it is and `schedules.tick` is the check.

mod agent_run;
mod cron;
mod draft;
pub(crate) mod engine;
mod follow_up;
pub use follow_up::FollowUp;

mod hooks;
mod launch;
mod marks;
mod mirror;
pub mod rules;
#[cfg(test)]
mod tests;
pub mod triggers;

use crate::relock::Relock;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, mpsc};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, MissedTickBehavior};

use crate::disk::saves::write_kept;
use crate::disk::tree::fault as node_fault;
use crate::run::Runner;
use crate::server::{Call, Events, Fault, Registry, Reply};
pub use engine::quiet_result;
pub(crate) use engine::upkeep_id;
use engine::{Commanded, Engine, HookCall, Hooked, Limits, Out};

/// How long a schedule's precheck may run before it counts as a no.
const PRECHECK_TIMEOUT_MS: u64 = 60_000;
/// The most of a precheck's output read back.
const PRECHECK_OUTPUT_BYTES: usize = 16 * 1024;

/// A run's log is read back at most this much from its end.
const LOG_TAIL_BYTES: u64 = 256 * 1024;

/// How often the clock ages out what agents left (`Engine::prune`), as main's hourly `pruneSchedules` did before the
/// native cutover dropped it; it also runs once as the journal opens.
const PRUNE_EVERY: Duration = Duration::from_secs(60 * 60);

/// `pmset -g systemstate` lists the system's capabilities; a dark wake lacks `Graphics` (XNU drops
/// kIOPMSystemCapabilityGraphics for it, display sleep alone keeps it). Approach after Orca (MIT, stablyai/orca
/// `src/main/power/macos-full-wake.ts`). An answer that cannot be read counts as awake: work is never held on a guess.
fn is_dark_wake(systemstate: &str) -> bool {
    systemstate
        .lines()
        .find_map(|line| line.split_once("Current System Capabilities are:"))
        .is_some_and(|(_, capabilities)| !capabilities.split_whitespace().any(|c| c == "Graphics"))
}

async fn dark_wake() -> bool {
    if !cfg!(target_os = "macos") {
        return false;
    }
    let read = tokio::process::Command::new("/usr/bin/pmset")
        .args(["-g", "systemstate"])
        .kill_on_drop(true)
        .output();
    match tokio::time::timeout(Duration::from_secs(2), read).await {
        Ok(Ok(output)) if output.status.success() => {
            is_dark_wake(&String::from_utf8_lossy(&output.stdout))
        }
        _ => false,
    }
}

pub fn system_now() -> i64 {
    crate::clock::wall_ms() as i64
}

/// `randomUUID()`.
fn uuid() -> String {
    let mut bytes = [0; 16];
    if crate::sys::random(&mut bytes).is_err() {
        // An id is no secret: the clock tells runs apart where the system has no random bytes.
        bytes = (SystemTime::now().duration_since(UNIX_EPOCH))
            .map_or(0, |since| since.as_nanos())
            .to_le_bytes();
    }
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

/// `bytes.toString("base64url")`.
fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let group = chunk
            .iter()
            .fold(0_u32, |group, byte| (group << 8) | u32::from(*byte))
            << (8 * (3 - chunk.len()));
        for place in 0..=chunk.len() {
            text.push(ALPHABET[(group >> (18 - 6 * place)) as usize & 63] as char);
        }
    }
    text
}

/// A new webhook key (`randomBytes(24).toString("base64url")`); empty where the system has no random bytes, which no
/// schedule can be saved with.
fn webhook_key() -> String {
    let mut bytes = [0; 24];
    match crate::sys::random(&mut bytes) {
        Ok(()) => base64url(&bytes),
        Err(_) => String::new(),
    }
}

/// The journal's writer: the newest state is written in one step by a thread of its own, so a rename Windows holds
/// back never holds a request.
struct JournalWrite {
    text: String,
    persisted: Option<mpsc::Sender<Result<(), String>>>,
}

struct Journal {
    file: PathBuf,
    mode: Option<u32>,
    label: &'static str,
    queue: Mutex<Option<mpsc::Sender<JournalWrite>>>,
    /// The writer thread, joined by `close`: nothing of it lands after the last write, not even a temp file.
    writer: Mutex<Option<std::thread::JoinHandle<()>>>,
    closed: Arc<AtomicBool>,
}

impl Journal {
    fn open(file: PathBuf, mode: Option<u32>, label: &'static str) -> Journal {
        let (queue, texts) = mpsc::channel::<JournalWrite>();
        let closed = Arc::new(AtomicBool::new(false));
        let writer = std::thread::spawn({
            let (file, closed) = (file.clone(), Arc::clone(&closed));
            move || {
                while let Ok(mut write) = texts.recv() {
                    // A checkpoint must be answered before the next write can replace it.
                    while write.persisted.is_none()
                        && let Ok(newer) = texts.try_recv()
                    {
                        write = newer;
                    }
                    let result = if closed.load(Ordering::SeqCst) {
                        Err("The journal closed.".to_owned())
                    } else {
                        write_kept(&file, write.text.as_bytes(), mode, 0o777)
                            .map(|_| ())
                            .map_err(|fault| fault.message)
                    };
                    if let Some(answer) = write.persisted {
                        let _ = answer.send(result);
                    } else if let Err(error) = result
                        && !closed.load(Ordering::SeqCst)
                    {
                        eprintln!("momo-core: couldn't save the {label}: {error}");
                    }
                }
            }
        });
        Journal {
            file,
            mode,
            label,
            queue: Mutex::new(Some(queue)),
            writer: Mutex::new(Some(writer)),
            closed,
        }
    }

    fn keep(&self, text: String) {
        if let Some(queue) = &*self.queue.relock() {
            let _ = queue.send(JournalWrite {
                text,
                persisted: None,
            });
        }
    }

    fn checkpoint(&self, text: String) -> Result<(), String> {
        let (answer, persisted) = mpsc::channel();
        self.queue
            .relock()
            .as_ref()
            .ok_or("The schedule journal is closed.")?
            .send(JournalWrite {
                text,
                persisted: Some(answer),
            })
            .map_err(|_| "The schedule writer stopped.")?;
        persisted
            .recv()
            .map_err(|_| "The schedule writer stopped.")?
    }

    /// The last content, written before this returns, once the writer thread ended: nothing older lands after it.
    fn close(&self, text: &str) {
        self.closed.store(true, Ordering::SeqCst);
        self.queue.relock().take();
        if let Some(writer) = self.writer.relock().take() {
            let _ = writer.join();
        }
        if let Err(fault) = write_kept(&self.file, text.as_bytes(), self.mode, 0o777) {
            eprintln!(
                "momo-core: couldn't save the {} on quit: {}",
                self.label, fault.message
            );
        }
    }
}

struct Service {
    name: String,
    events: Events,
    engine: Mutex<Engine>,
    triggers: Mutex<Option<triggers::Triggers>>,
    log_dir: PathBuf,
    /// The clock is main's: every request says the time, and there is no timer here.
    manual: bool,
    /// How a precheck command runs (main's shell, `-c`, its environment); none: prechecks say no.
    shell: Option<Runner>,
    journal: Journal,
    /// Run-now commands waiting for main's word on their charge, by ask.
    waits: Mutex<HashMap<u64, oneshot::Sender<Result<(), Fault>>>>,
    clock: Mutex<Option<JoinHandle<()>>>,
    closed: watch::Sender<bool>,
}

static SERVICES: LazyLock<Mutex<HashMap<String, Arc<Service>>>> = LazyLock::new(Default::default);
/// Wakes a page command waiting for main to open its journal (`local_command`): each open, once its journal is read.
static OPENED: LazyLock<tokio::sync::Notify> = LazyLock::new(tokio::sync::Notify::new);
/// How long a page command waits for the opening: main opens the journal at launch and after a core restart, and asks
/// again `REOPEN_MS` (30 s) after an open the core refused.
const OPENING_WAIT: Duration = Duration::from_secs(35);

#[derive(Serialize)]
struct Named<'a, T: Serialize> {
    service: &'a str,
    #[serde(flatten)]
    told: T,
}

#[derive(Serialize)]
struct Files {
    log: String,
    prompt: String,
}

impl Service {
    fn tell<T: Serialize>(&self, event: &str, told: T) {
        self.events.send(
            event,
            &Named {
                service: &self.name,
                told,
            },
        );
    }

    fn log_file(&self, run: &str) -> PathBuf {
        self.log_dir.join(format!("{run}.log"))
    }

    fn prompt_file(&self, run: &str) -> PathBuf {
        self.log_dir.join(format!("{run}.prompt"))
    }

    /// The moment a request happens at.
    fn at(&self, given: Option<f64>) -> i64 {
        match given {
            Some(now) if self.manual => now as i64,
            _ if self.manual => self.engine.relock().now(),
            _ => system_now(),
        }
    }

    /// One entry into the engine, and everything it left to do.
    fn with<T>(&self, entry: impl FnOnce(&mut Engine) -> T) -> T {
        let mut engine = self.engine.relock();
        let answer = entry(&mut engine);
        self.settle(&mut engine);
        answer
    }

    fn settle(&self, engine: &mut Engine) {
        loop {
            let outs = std::mem::take(&mut engine.outs);
            if outs.is_empty() {
                break;
            }
            for out in outs {
                self.carry_out(engine, out);
            }
        }
    }

    fn publish_state(&self, engine: &mut Engine, state: Value) {
        if let Some(triggers) = self.triggers.relock().as_mut() {
            let now = engine.now();
            triggers.sync(self, engine, &state, now);
        }
        self.tell("schedules.state", serde_json::json!({ "state": state }));
    }

    fn checkpoint(&self, engine: &mut Engine) -> Result<(), String> {
        self.journal.checkpoint(engine.journal())?;
        let state = engine.state();
        self.publish_state(engine, state);
        self.settle(engine);
        Ok(())
    }

    /// Register under the engine lock so the answer cannot overtake its waiter.
    fn wait_for(&self, ask: u64) -> oneshot::Receiver<Result<(), Fault>> {
        let (answer, waiting) = oneshot::channel();
        self.waits.relock().insert(ask, answer);
        waiting
    }

    fn carry_out(&self, engine: &mut Engine, out: Out) {
        let now = engine.now();
        match out {
            Out::Changed {
                state,
                journal,
                durable,
            } => {
                if durable {
                    // A receipt (a one-time start spent, a delivery taken): on disk before the start it guards. A
                    // write that fails leaves the receipt in memory and the journal's own retries (`write_kept`).
                    if let Err(error) = self.journal.checkpoint(journal) {
                        eprintln!("momo-core: couldn't save a schedule's receipt: {error}");
                    }
                } else {
                    self.journal.keep(journal);
                }
                self.publish_state(engine, state);
            }
            // A trigger not watching yet (sources start once the first window loaded) is asked again at the next
            // check; the deadline runs unchecked only after `VERIFY_WAIT_MS` without an answer.
            Out::Verify { ask, schedule, by } => {
                if let Some(triggers) = self.triggers.relock().as_mut() {
                    triggers.verify(&schedule, ask, by);
                }
            }
            Out::Closed { journal } => self.journal.close(&journal),
            Out::Remember { ask, device, reservation_id } => self.tell(
                "schedules.remember",
                serde_json::json!({ "ask": ask, "device": device, "reservationId": reservation_id }),
            ),
            Out::Reserve { ask, device, reservation_id } => self.tell(
                "schedules.reserve",
                serde_json::json!({ "ask": ask, "device": device, "reservationId": reservation_id }),
            ),
            Out::Refund { charge } => {
                self.tell("schedules.refund", serde_json::json!({ "charge": charge }))
            }
            Out::Prepare { run, prompt, cwd } => {
                let failed = self.prepare(&run, &prompt, cwd.as_deref());
                engine.prepared(&run, failed, now);
            }
            Out::Start {
                run,
                schedule,
                wake,
                charge,
            } => {
                let files = Files {
                    log: self.log_file(&run).to_string_lossy().into_owned(),
                    prompt: self.prompt_file(&run).to_string_lossy().into_owned(),
                };
                self.tell(
                    "schedules.start",
                    serde_json::json!({ "run": run, "schedule": schedule, "files": files, "wake": wake, "charge": charge }),
                );
            }
            Out::WakeLog { run, text } => {
                let file = self.log_file(&run);
                if let Err(error) = fs::write(&file, text) {
                    engine.ended(
                        &run,
                        None,
                        Some(node_fault(&error, "open", &file).message),
                        now,
                    );
                }
            }
            Out::Stop { run } => self.tell("schedules.stop", serde_json::json!({ "run": run })),
            Out::Note { session, text } => self.tell(
                "schedules.note",
                serde_json::json!({ "session": session, "text": text }),
            ),
            Out::Precheck { ask, command, cwd } => self.precheck(ask, command, cwd, now),
            Out::Result { run, name, to, failed } => {
                if failed {
                    self.tell(
                        "schedules.result",
                        serde_json::json!({ "run":run, "name":name, "to":to, "failed":true }),
                    );
                    return;
                }
                let log = fs::read(self.log_file(&run))
                    .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
                    .unwrap_or_default();
                let answer = engine::run_answer(&log);
                if !answer.is_empty() {
                    self.tell(
                        "schedules.result",
                        serde_json::json!({ "run": run, "name": name, "to": to, "text": answer }),
                    );
                }
            }
            Out::RemovePrompt { run } => {
                let _ = fs::remove_file(self.prompt_file(&run));
            }
            Out::RemoveLogs { runs } => {
                for run in runs {
                    let _ = fs::remove_file(self.log_file(&run));
                }
            }
            // Written before the run that reads it starts (outs are carried out in order), beside the run logs; a
            // body that cannot be written leaves the run its quoted fields.
            Out::HookBody { file, body } => {
                let written =
                    fs::create_dir_all(&self.log_dir).and_then(|()| fs::write(&file, body));
                if let Err(error) = written {
                    eprintln!("momo-core: couldn't save a webhook call's body: {error}");
                }
            }
            Out::RemoveFiles { files } => {
                for file in files {
                    let _ = fs::remove_file(file);
                }
            }
        }
    }

    /// A run's files; why they could not be made, or that its folder is gone.
    fn prepare(&self, run: &str, prompt: &str, cwd: Option<&str>) -> Option<String> {
        if let Err(error) = fs::create_dir_all(&self.log_dir) {
            return Some(node_fault(&error, "mkdir", &self.log_dir).message);
        }
        // A wake-up's prompt goes into its session: it has no file and needs no folder.
        let cwd = cwd?;
        let file = self.prompt_file(run);
        if let Err(error) = fs::write(&file, prompt) {
            return Some(node_fault(&error, "open", &file).message);
        }
        (!Path::new(cwd).exists()).then(|| format!("Project folder not found: {cwd}"))
    }

    /// Runs a start's precheck on a task of its own and gives the engine its answer: yes when it exited 0 within
    /// `PRECHECK_TIMEOUT_MS`, else no with what it printed (or why it could not run).
    fn precheck(&self, ask: u64, command: String, cwd: String, now: i64) {
        let name = self.name.clone();
        let Some(shell) = self.shell.clone() else {
            // Under the engine's lock already (`carry_out`): answered on a task, as a run's end is.
            tokio::spawn(async move {
                if let Ok(service) = service(&name) {
                    service.with(|engine| {
                        engine.prechecked(ask, false, "Prechecks cannot run here", now)
                    });
                }
            });
            return;
        };
        tokio::spawn(async move {
            let timeout = Duration::from_millis(PRECHECK_TIMEOUT_MS);
            let (ok, output) =
                launch::precheck(&shell, &command, &cwd, timeout, PRECHECK_OUTPUT_BYTES).await;
            let Ok(service) = service(&name) else {
                return;
            };
            let now = service.at(None);
            service.with(|engine| engine.prechecked(ask, ok, &output, now));
        });
    }

    async fn close(&self, given: Option<f64>) {
        let now = self.at(given);
        let drained = self.with(|engine| {
            let drained = self
                .triggers
                .relock()
                .take()
                .map(|triggers| triggers.close(self));
            engine.close(now);
            drained
        });
        if let Some(clock) = self.clock.relock().take() {
            clock.abort();
        }
        self.waits.relock().clear();
        if let Some(mut drained) = drained {
            while drained.recv().await.is_some() {}
        }
        self.closed.send_replace(true);
    }
}

fn service(name: &str) -> Result<Arc<Service>, Fault> {
    SERVICES
        .relock()
        .get(name)
        .cloned()
        .ok_or_else(|| Fault::new("schedules_closed", "These schedules are not open"))
}

fn service_for_file(file: &Path) -> Option<Arc<Service>> {
    SERVICES
        .relock()
        .values()
        .find(|s| s.journal.file == file)
        .cloned()
}

fn bot_schedule_service(file: &Path) -> Result<Arc<Service>, String> {
    service_for_file(file).ok_or_else(|| "The bot's schedules are not open yet.".into())
}

pub(crate) fn claim_follow_up(
    file: &Path,
    id: &str,
    run: &str,
    session: &str,
    link: &FollowUp,
) -> bool {
    let Some(service) = service_for_file(file) else {
        return false;
    };
    let mut engine = service.engine.relock();
    // Never dispatch if the spent receipt could have been lost on a full disk.
    engine.claim_follow_up(id, run, session, link)
        && service.journal.checkpoint(engine.journal()).is_ok()
}

pub(crate) fn starts_on_event(file: &Path, id: &str) -> Option<bool> {
    let service = bot_schedule_service(file).ok()?;
    let engine = service.engine.relock();
    engine.starts_on_event(id)
}

/// Opens the bot schedules in `file` holding `stored` as a launch would (`schedules.open`); its service's name.
#[cfg(any(test, feature = "test-support"))]
pub fn open_for_test(file: &Path, stored: &Value) -> String {
    open_with_legacy_for_test(file, stored, &[])
}

#[cfg(any(test, feature = "test-support"))]
fn open_with_legacy_for_test(file: &Path, stored: &Value, legacy_ids: &[String]) -> String {
    use crate::server::{Call, Scope};
    std::fs::write(file, stored.to_string()).unwrap();
    let name = uuid();
    let dir = file.parent().unwrap();
    let (frames, _rx) = tokio::sync::mpsc::unbounded_channel();
    open(&Call {
        params: serde_json::value::to_raw_value(&serde_json::json!({
            "service": name, "file": file, "logDir": dir, "tickMs": 30000, "minuteMs": 60000,
            "legacyBotScheduleIds":legacy_ids,
            "manual": true, "charges": true, "wakes": true, "now": 0,
            "limits": {"runsKept": 200, "runsPerSchedule": 20, "onceDoneKept": 20, "chainLimit": 10, "agentPrefix": "[agent] "}
        }))
        .unwrap(),
        bin: None,
        scope: Scope::detached(),
        events: crate::server::test_events(&frames),
    })
    .unwrap();
    name
}

/// Forgets the service `open_for_test` opened.
#[cfg(any(test, feature = "test-support"))]
pub fn close_for_test(name: &str) {
    SERVICES.relock().remove(name);
}

/// Called only with the host's pinned home, never through `schedules.command` or a peer's create draft.
pub fn install_bot_routines(
    file: &Path,
    bot: &crate::agentctl::journal::bots::BotRecord,
) -> Result<(), String> {
    let service = bot_schedule_service(file)?;
    let now = service.at(None);
    let mut engine = service.engine.relock();
    engine
        .install_peer_routines(bot, now)
        .map_err(|fault| fault.message)?;
    service.checkpoint(&mut engine)
}

/// Bot passes and schedule startup can race. If the service is still opening the next pass retries.
pub(crate) fn sync_memory_upkeep(file: &Path, bots: &[crate::agentctl::journal::bots::BotRecord]) {
    if let Ok(service) = bot_schedule_service(file) {
        let now = service.at(None);
        service.with(|engine| engine.sync_memory_upkeep(bots, now));
    }
}

/// A host-performed bot rename can move a dormant routine with its bot, without granting schedule edit authority.
pub fn move_dormant_routine(
    file: &Path,
    bot: &crate::agentctl::journal::bots::BotRecord,
    id: &str,
    title: Option<&str>,
    moved_home: Option<&str>,
) -> Result<bool, String> {
    let service = bot_schedule_service(file)?;
    let mut engine = service.engine.relock();
    if !engine
        .move_dormant_routine(bot, id, title, moved_home)
        .map_err(|fault| fault.message)?
    {
        return Ok(false);
    }
    service.checkpoint(&mut engine)?;
    Ok(true)
}

/// The host moved a chat of its own to another account or backend (`promote_local_session`): its routines wake, and
/// send their results to, the chat at `to`. Never reached through `schedules.command`, so no device can re-aim a
/// routine with it. Whether anything moved; nothing does while the schedules are not open (no routine runs then).
pub fn move_wake_session(file: &Path, from: &str, to: &str) -> Result<bool, String> {
    let Some(service) = service_for_file(file) else {
        return Ok(false);
    };
    let mut engine = service.engine.relock();
    if !engine.move_wake_session(from, to) {
        return Ok(false);
    }
    // Before the state is published: the live sources follow the chat instead of starting over without their marks
    // and the events kept for their next run.
    if let Some(triggers) = service.triggers.relock().as_mut() {
        triggers.rewake(from, to);
    }
    service.checkpoint(&mut engine)?;
    Ok(true)
}

/// The chats `file`'s Slack threads wake (none while the schedules are not open).
pub(crate) fn thread_chats(file: &Path) -> Vec<String> {
    service_for_file(file)
        .map(|service| service.engine.relock().thread_chats())
        .unwrap_or_default()
}

/// `chats` became home chats: no Slack thread of `file` has them any more.
pub(crate) fn release_threads(file: &Path, chats: &[String]) {
    if let Some(service) = service_for_file(file) {
        service.with(|engine| engine.release_threads(chats));
    }
}

/// Closes every service whose events go to `events`' output, or to none any more. `serve` calls it when its input
/// ended: a main that died never asks, and the request it keeps open on each service would keep the core alive.
pub async fn close_all(events: &Events) {
    let ending: Vec<Arc<Service>> = {
        let mut services = SERVICES.relock();
        let names: Vec<String> = services
            .iter()
            .filter(|(_, service)| !service.events.reaches_another(events))
            .map(|(name, _)| name.clone())
            .collect();
        names
            .iter()
            .filter_map(|name| services.remove(name))
            .collect()
    };
    for service in ending {
        service.close(None).await;
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OpenParams {
    /// Main's name for the service.
    service: String,
    /// `schedules.json`.
    file: String,
    /// Captured by the agent controller before boot can rewrite the registry.
    #[serde(default)]
    legacy_bot_schedule_ids: Vec<String>,
    /// The folder of the run logs (and each running prompt).
    log_dir: String,
    /// How often due schedules are checked.
    tick_ms: u64,
    /// The length of a minute for intervals; only a test launch shortens it.
    minute_ms: i64,
    manual: bool,
    /// Whether main charges paired devices (`reserve`) and delivers wake-ups (`wake`).
    charges: bool,
    wakes: bool,
    limits: Limits,
    now: Option<f64>,
    /// How a precheck runs; absent from an older main: prechecks say no.
    #[serde(default)]
    shell: Option<Runner>,
}

#[derive(Deserialize)]
struct At {
    service: String,
    now: Option<f64>,
}

#[derive(Deserialize)]
struct CommandParams {
    request: Value,
    origin: Option<String>,
    #[serde(rename = "reservationId")]
    reservation_id: Option<String>,
    /// A person asks from this computer or its paired page. A paired computer (`origin`) says so in the request.
    #[serde(default)]
    person: bool,
}

#[derive(Deserialize)]
struct CreateParams {
    draft: Value,
    origin: Option<String>,
}

/// A webhook call as the edge read it: the bearer key it sent, its headers (lowercase names, credentials included:
/// the engine leaves those out of what a run is told) and its body, base64.
#[derive(Deserialize)]
struct WebhookParams {
    id: String,
    #[serde(default)]
    bearer: Option<String>,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    #[serde(default)]
    body: String,
    /// A bot's Slack connector's signing secret; never kept or told.
    #[serde(default)]
    secret: Option<String>,
    /// The bot's Slack app (`slack-…`), whose signing secret the core's vault keeps (#408).
    #[serde(default, rename = "slackApp")]
    slack_app: Option<String>,
}

#[derive(Deserialize)]
struct PruneParams {
    at: f64,
}

#[derive(Deserialize)]
struct ReservedParams {
    ask: u64,
    /// Why the device has no request left; absent when one was counted.
    refused: Option<String>,
}

#[derive(Deserialize)]
struct RememberedParams {
    ask: u64,
    accepted: bool,
    refused: Option<String>,
}

#[derive(Deserialize)]
struct RunParams {
    run: String,
}

#[derive(Deserialize)]
struct EndedParams {
    run: String,
    code: Option<i64>,
    error: Option<String>,
    /// What a fresh run's model replies used, when its omp's extension counted it.
    #[serde(default)]
    usage: Option<Value>,
    /// The session file a fresh run's omp saved, and the worktree it ran in, when main knows them.
    #[serde(default)]
    session: Option<String>,
    #[serde(default)]
    worktree: Option<String>,
}

/// A request's service and moment, and its own params.
fn asked<T: serde::de::DeserializeOwned>(call: &Call) -> Result<(Arc<Service>, i64, T), Fault> {
    let at: At = call.params()?;
    let service = service(&at.service)?;
    let now = service.at(at.now);
    Ok((service, now, call.params()?))
}

fn open(call: &Call) -> Result<Reply, Fault> {
    let params: OpenParams = call.params()?;
    let mut engine = Engine::new(
        params.limits,
        params.minute_ms,
        params.charges,
        params.wakes,
        Box::new(rules::Local),
        Box::new(uuid),
        Box::new(webhook_key),
    );
    engine.set_hook_dir(PathBuf::from(&params.log_dir));
    let file = PathBuf::from(&params.file);
    let service = Arc::new(Service {
        name: params.service.clone(),
        events: call.events.clone(),
        engine: Mutex::new(engine),
        triggers: Mutex::default(),
        log_dir: PathBuf::from(&params.log_dir),
        manual: params.manual,
        shell: params.shell,
        // It holds the webhook keys and signing secrets: this user's alone.
        journal: Journal::open(file.clone(), Some(0o600), "schedules"),
        waits: Mutex::default(),
        clock: Mutex::default(),
        closed: watch::channel(false).0,
    });
    let mut engine = service.engine.relock();
    {
        let mut services = SERVICES.relock();
        if services.contains_key(&params.service) {
            return Err(Fault::new(
                "invalid_params",
                "These schedules are open already",
            ));
        }
        services.insert(params.service, Arc::clone(&service));
    }
    // What `readFile(file, "utf8")` read; a file that is not there is an empty journal.
    let stored = fs::read(&file).ok();
    let stored = stored.as_deref().map(String::from_utf8_lossy);
    let now = match params.now {
        Some(now) if params.manual => now as i64,
        _ => system_now(),
    };
    // Old bot journals named their private schedules by id. Only read those strings for migration:
    // some versions wrote booleans or objects in the same fields.
    let registry = crate::agentctl::journal::read_array(&file.with_file_name("bots.json"));
    engine.load_with_registry(
        stored.as_deref(),
        now,
        &registry,
        &params.legacy_bot_schedule_ids,
    );
    engine.catch_up(now);
    engine.prune(now, now);
    let state = engine.state();
    service.settle(&mut engine);
    drop(engine);
    OPENED.notify_waiters();
    if !params.manual {
        let period = Duration::from_millis(params.tick_ms.max(1));
        let ticking = Arc::downgrade(&service);
        let clock = tokio::spawn(async move {
            let mut ticks = tokio::time::interval_at(Instant::now() + period, period);
            // A wall-clock check at each tick: a computer that slept starts what came due once, not once per tick missed.
            ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
            let mut pruned = Instant::now();
            loop {
                ticks.tick().await;
                let Some(service) = ticking.upgrade() else {
                    break;
                };
                if pruned.elapsed() >= PRUNE_EVERY {
                    pruned = Instant::now();
                    let now = system_now();
                    service.with(|engine| engine.prune(now, now));
                }
                let now = system_now();
                // A Mac in a dark wake (Power Nap) runs the CPU with no display: a start then would run while the
                // person cannot see it and the lid may close again any second, so what is due waits for the full wake.
                if service.with(|engine| engine.has_due(now)) && dark_wake().await {
                    continue;
                }
                service.with(|engine| engine.tick(system_now()));
            }
        });
        *service.clock.relock() = Some(clock);
    }
    Reply::json(&state)
}

async fn command(call: Call) -> Result<Reply, Fault> {
    let (service, now, params): (_, _, CommandParams) = asked(&call)?;
    Reply::json(&apply_command(&service, now, params).await?)
}

/// Pages and agents share the open engine and its quota waiters. On launch or core restart
/// both can queue behind journal opening for up to [`OPENING_WAIT`].
async fn local_service(user_data: &Path) -> Result<Arc<Service>, Fault> {
    let file = user_data.join("schedules.json");
    opened_service(&file, OPENING_WAIT).await.ok_or_else(|| {
        Fault::new(
            "routines_unavailable",
            "Scheduled runs are not available yet",
        )
    })
}

pub(crate) async fn local_command(
    user_data: &Path,
    request: Value,
    person: bool,
    reservation_id: Option<String>,
) -> Result<Value, Fault> {
    let service = local_service(user_data).await?;
    let now = service.at(None);
    apply_command(
        &service,
        now,
        CommandParams {
            request,
            person,
            reservation_id,
            origin: None,
        },
    )
    .await
}

/// The service over `file`, waiting up to `wait` for main to open it.
async fn opened_service(file: &Path, wait: Duration) -> Option<Arc<Service>> {
    let deadline = Instant::now() + wait;
    loop {
        let opened = OPENED.notified();
        tokio::pin!(opened);
        opened.as_mut().enable();
        if let Some(service) = service_for_file(file) {
            return Some(service);
        }
        if tokio::time::timeout_at(deadline, opened).await.is_err() {
            return service_for_file(file);
        }
    }
}

async fn apply_command(
    service: &Arc<Service>,
    now: i64,
    params: CommandParams,
) -> Result<Value, Fault> {
    if params.request["action"] == "mirror" {
        if params.origin.is_some() {
            return Err(Fault::new(
                "schedule_error",
                "A bot's Slack thread chat is this computer's own",
            ));
        }
        return mirror::action(service, params.request).await;
    }
    let mut answered = None;
    let waiting = {
        let mut engine = service.engine.relock();
        if params.request["action"] == "answerAsker" {
            answered = asker_of(&engine.state(), &params.request);
        }
        let commanded =
            if params.person || params.origin.is_some() && params.request["person"] == true {
                engine.person_command(
                    &params.request,
                    params.origin.as_deref(),
                    params.reservation_id.as_deref(),
                    now,
                )
            } else {
                engine.command(
                    &params.request,
                    params.origin.as_deref(),
                    params.reservation_id.as_deref(),
                    now,
                )
            };
        service.settle(&mut engine);
        match commanded? {
            Commanded::Done => None,
            Commanded::Asked(ask) => Some(service.wait_for(ask)),
        }
    };
    if let Some(waiting) = waiting {
        waiting
            .await
            .map_err(|_| Fault::new("schedules_closed", "The schedules closed"))??;
    }
    if let Some((schedule, asker)) = answered
        && let Some(control) = crate::agentctl::service::for_items_file(
            &service.journal.file.with_file_name("items.json"),
        )
    {
        control.record_access(&schedule, &asker, params.request["allow"] == true, now);
    }
    Ok(service.engine.relock().state())
}

/// The routine and the person still waiting that an `answerAsker` names, for the question inbox's history.
fn asker_of(state: &Value, request: &Value) -> Option<(Value, Value)> {
    let id = request["id"].as_str()?;
    let named = |rows: &Value, key: &str, value: &Value| {
        rows.as_array()?
            .iter()
            .find(|row| row[key] == *value)
            .cloned()
    };
    let asker = named(&state["asking"][id], "person", &request["person"])
        .filter(|asker| asker["declined"] != true)?;
    Some((named(&state["schedules"], "id", &request["id"])?, asker))
}

fn create(call: &Call) -> Result<Reply, Fault> {
    let (service, now, params): (_, _, CreateParams) = asked(call)?;
    Reply::json(&apply_create(
        &service,
        &params.draft,
        params.origin.as_deref(),
        now,
        None,
    )?)
}

pub(crate) async fn local_create(
    user_data: &Path,
    draft: &crate::agentctl::service::types::ScheduleDraft,
) -> Result<Value, Fault> {
    let service = local_service(user_data).await?;
    let group = draft
        .routine
        .as_ref()
        .and_then(|mark| mark.group_origin.as_ref());
    apply_create(
        &service,
        &serde_json::json!(draft),
        None,
        service.at(None),
        group,
    )
}

fn apply_create(
    service: &Service,
    draft: &Value,
    origin: Option<&str>,
    now: i64,
    group: Option<&crate::agentctl::journal::rooms::GroupOrigin>,
) -> Result<Value, Fault> {
    service.with(|engine| {
        let id = match group {
            Some(_) => engine.create_bound(draft, origin, now, group)?,
            None => engine.create(draft, origin, now)?,
        };
        Ok(serde_json::json!({ "id": id, "state": engine.state() }))
    })
}

fn reserved(call: &Call) -> Result<Reply, Fault> {
    let (service, now, params): (_, _, ReservedParams) = asked(call)?;
    let outcome =
        service.with(|engine| engine.reserved(params.ask, params.refused.as_deref(), now));
    if let (Some(outcome), Some(waiting)) = (outcome, service.waits.relock().remove(&params.ask)) {
        let _ = waiting.send(outcome);
    }
    Reply::json(&())
}

/// The run's captured output, from its end when long.
fn log(call: &Call) -> Result<Reply, Fault> {
    let (service, _, params): (_, _, RunParams) = asked(call)?;
    Reply::json(&run_log(&service, &params.run)?)
}

/// `schedules:log` for this computer, answered by the core (was main's `routines.ipcPort.schedulesLog` reading the
/// service it opened over `<userData>/schedules.json`): run `run`'s captured output, from its end when long.
pub fn local_log(user_data: &Path, run: &str) -> Result<String, Fault> {
    let journal = user_data.join("schedules.json");
    let service = service_for_file(&journal)
        .ok_or_else(|| Fault::new("schedules_closed", "These schedules are not open"))?;
    run_log(&service, run)
}

fn run_log(service: &Service, run: &str) -> Result<String, Fault> {
    use std::io::{Read, Seek, SeekFrom};
    if !service.engine.relock().has_run(run) {
        return Err(Fault::new("schedule_error", "Run not found"));
    }
    let path = service.log_file(run);
    let Ok(mut file) = fs::File::open(&path) else {
        return Ok(String::new());
    };
    let read = (|| {
        let size = file.metadata()?.len();
        file.seek(SeekFrom::Start(size.saturating_sub(LOG_TAIL_BYTES)))?;
        let mut tail = Vec::new();
        file.take(LOG_TAIL_BYTES).read_to_end(&mut tail)?;
        Ok(tail)
    })();
    let tail = read.map_err(|error: std::io::Error| node_fault(&error, "read", &path))?;
    Ok(String::from_utf8_lossy(&tail).into_owned())
}

async fn closed(call: Call) -> Result<Reply, Fault> {
    let at: At = call.params()?;
    // A service main never opened, or closed before it asked, is closed.
    if let Ok(service) = service(&at.service) {
        let mut closed = service.closed.subscribe();
        drop(service);
        let _ = closed.wait_for(|closed| *closed).await;
    }
    Reply::json(&())
}

pub fn register(registry: &mut Registry) {
    mirror::register(registry);
    momo_base::handle!(
        registry,
        "schedules.open",
        |call| async move { open(&call) }
    );
    registry.add("schedules.command", |call| Box::pin(command(call)));
    momo_base::handle!(
        registry,
        "schedules.create",
        |call| async move { create(&call) }
    );
    momo_base::handle!(registry, "schedules.webhook", |call| async move {
        let (service, now, params): (_, _, WebhookParams) = asked(&call)?;
        let body = base64::engine::general_purpose::STANDARD
            .decode(params.body.as_bytes())
            .map_err(|_| Fault::new("invalid_params", "A webhook body is base64"))?;
        let hook = HookCall {
            bearer: params.bearer,
            headers: params.headers,
            body,
            secret: params.secret.or_else(|| {
                crate::routines::accounts::slack_tokens(params.slack_app.as_deref()?)?
                    .signing_secret
            }),
        };
        let (answer, waiting) =
            service.with(|engine| match engine.webhook(&params.id, &hook, now) {
                Hooked::Answer(verdict) => (verdict, None),
                Hooked::Asked(ask) => ("fired", Some(service.wait_for(ask))),
            });
        if let Some(waiting) = waiting {
            match waiting
                .await
                .map_err(|_| Fault::new("schedules_closed", "The schedules closed"))?
            {
                Err(fault) if fault.code == "quota_duplicate" => {
                    return Reply::json(&"duplicate");
                }
                result => result?,
            }
        }
        Reply::json(&answer)
    });
    momo_base::handle!(registry, "schedules.prune", |call| async move {
        let (service, now, params): (_, _, PruneParams) = asked(&call)?;
        service.with(|engine| engine.prune(params.at as i64, now));
        Reply::json(&())
    });
    // The computer woke from sleep (main's `powerMonitor` `resume`): timed starts wait for the settle, and a bot's
    // Slack socket waiting to reconnect goes at once.
    momo_base::handle!(registry, "schedules.resumed", |call| async move {
        let (service, now, _): (_, _, Value) = asked(&call)?;
        service.with(|engine| engine.resumed(now));
        crate::routines::runtime::wake_sockets();
        Reply::json(&())
    });
    momo_base::handle!(registry, "schedules.tick", |call| async move {
        let (service, now, _): (_, _, Value) = asked(&call)?;
        service.with(|engine| engine.tick(now));
        Reply::json(&())
    });
    momo_base::handle!(registry, "schedules.remembered", |call| async move {
        let (service, now, params): (_, _, RememberedParams) = asked(&call)?;
        let outcome = service.with(|engine| {
            engine.remembered(params.ask, params.accepted, params.refused.as_deref(), now)
        });
        if let Some(waiting) = service.waits.relock().remove(&params.ask) {
            let _ = waiting.send(outcome);
        }
        Reply::json(&())
    });
    momo_base::handle!(registry, "schedules.reserved", |call| async move {
        reserved(&call)
    });
    momo_base::handle!(registry, "schedules.started", |call| async move {
        let (service, now, params): (_, _, RunParams) = asked(&call)?;
        service.with(|engine| engine.started(&params.run, now));
        Reply::json(&())
    });
    momo_base::handle!(registry, "schedules.ended", |call| async move {
        let (service, now, params): (_, _, EndedParams) = asked(&call)?;
        service.with(|engine| {
            if let Some(usage) = params.usage {
                engine.usage(&params.run, usage);
            }
            engine.run_facts(&params.run, params.session, params.worktree);
            engine.ended(&params.run, params.code, params.error, now)
        });
        Reply::json(&())
    });
    registry.add("schedules.log", |call| Box::pin(async move { log(&call) }));
    momo_base::handle!(registry, "schedules.close", |call| async move {
        let at: At = call.params()?;
        // Closing twice, or after the core's input ended, has nothing left to close.
        let service = SERVICES.relock().remove(&at.service);
        if let Some(service) = service {
            service.close(at.now).await;
        }
        Reply::json(&())
    });
    registry.add("schedules.closed", |call| Box::pin(closed(call)));
    triggers::register(registry);
    launch::register(registry);
}

/// A table of `captured.json`: what the TypeScript answered for the same inputs before it was deleted (commit
/// `c609c6c4`).
#[cfg(test)]
fn captured(table: &str) -> Vec<Value> {
    let rows: Value = serde_json::from_str(include_str!("captured.json")).unwrap();
    rows[table].as_array().unwrap().clone()
}

#[cfg(test)]
mod host_tests {
    use super::*;

    #[test]
    fn spells_ids_and_keys_as_node_did() {
        let id = uuid();
        let parts: Vec<&str> = id.split('-').collect();
        assert_eq!(
            parts.iter().map(|part| part.len()).collect::<Vec<_>>(),
            [8, 4, 4, 4, 12]
        );
        assert!(parts[2].starts_with('4'));
        assert!(matches!(parts[3].as_bytes()[0], b'8' | b'9' | b'a' | b'b'));
        assert_ne!(id, uuid());
        // Node's own answers for the same bytes.
        assert_eq!(base64url(b""), "");
        assert_eq!(base64url(&[0xfb]), "-w");
        assert_eq!(base64url(&[0xfb, 0xff]), "-_8");
        assert_eq!(base64url(&[0xfb, 0xff, 0xfe]), "-__-");
        assert_eq!(base64url(b"any carnal pleas"), "YW55IGNhcm5hbCBwbGVhcw");
        assert_eq!(webhook_key().len(), 32);
    }
}
