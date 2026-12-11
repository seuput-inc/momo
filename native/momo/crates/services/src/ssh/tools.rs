//! Settings › SSH tools on this computer (contract `src/shared/ssh-tools.ts`; was main's `SshTools`,
//! `src/main/ssh/service.ts`): what the person wants running. C151 port forwards, saved per server in
//! `<userData>/ssh-forwards.json` (`store`) and started again at launch, and a watch of the server's listening ports;
//! C152 a dropped forward reconnects with a growing delay until the grace time runs out ("Reconnect now" skips the
//! wait); C149 the ssh-agent and key state. Every change reaches every desktop window as `ssh-tools:state`, every
//! change of the waiting questions as `ssh-tools:prompt` (`pages.broadcast`).
//!
//! One `SshTools` per core, opened by main's `ssh.tools` and ended by `ssh.toolsClose` or when main's connection ends.
//! Its state sits behind one lock that is never held across an await: a command's checks and its changes happen in one
//! step, and an ssh is started under the lock once its forward or watch is seen still wanted, so a stop, a remove or a
//! close either comes first (nothing starts) or finds the run and ends it.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use momo_base::relock::Relock;
use serde::{Deserialize as _, Serialize};
use serde_json::{Number, Value};
use tokio::sync::{Notify, oneshot, watch};
use tokio::task::AbortHandle;

use super::askpass::{Askpass, Prompt};
use super::rules::{self, Failure, Target, refused};
use super::store::{self, Store};
use super::{
    Heard, How, Stays, blocking, config_of, forget, free_port, launch, listen_fault, make_key,
    overlong, plan_by, random_hex,
};
use crate::server::{Events, Fault, Scope};

/// `SSH_TOOLS_STATE` and `SSH_TOOLS_PROMPT` (`src/shared/ssh-tools.ts`).
pub(super) const SSH_TOOLS_STATE: &str = "ssh-tools:state";
pub(super) const SSH_TOOLS_PROMPT: &str = "ssh-tools:prompt";

/// How often, and how far apart, the local port is asked for again behind this forward's own ssh that just closed.
const OWN_PORT_RELEASE_ASKS: u32 = 30;
const OWN_PORT_RELEASE: Duration = Duration::from_millis(100);
/// Waits before reconnect attempt 1, 2, 3, …; the last repeats.
const RETRY_DELAYS_MS: [u64; 5] = [2_000, 5_000, 10_000, 30_000, 60_000];
/// `SSH_GRACE_MIN_MS`, `SSH_GRACE_MAX_MS`, `SSH_GRACE_DEFAULT_MS`.
const GRACE_MIN_MS: u64 = 60_000;
const GRACE_MAX_MS: u64 = 7 * 24 * 60 * 60_000;
const GRACE_DEFAULT_MS: u64 = 60 * 60_000;
/// `SSH_PORT_POLL_SECONDS`: watched ports refresh this often.
const POLL_SECONDS: u32 = 5;
/// `SSH_PROMPT_TIMEOUT_MS`: an unanswered question is cancelled after this long.
const PROMPT_TIMEOUT: Duration = Duration::from_secs(120);

fn invalid() -> Fault {
    refused("Invalid SSH tools request")
}

fn unknown_forward() -> Fault {
    Fault::new("unknown_forward", "Unknown forward")
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

/// The wait before reconnect attempt `attempt + 1`.
fn retry_delay(attempt: u32) -> u64 {
    RETRY_DELAYS_MS[(attempt as usize).min(RETRY_DELAYS_MS.len() - 1)]
}

/// A request of the page (`SshToolsRequest`), checked as main's zod schema checked it: the shape only. What a host, a
/// user, a key path and a port may be is `rules`', checked where the arguments are built.
enum Request {
    State,
    Watch {
        target: Target,
        on: bool,
    },
    Forward {
        target: Target,
        remote_port: f64,
        local_port: Option<f64>,
    },
    Stop(String),
    Remove(String),
    Reconnect(String),
    SetGrace(u64),
    ForgetHostKey(Target),
    Answer {
        id: String,
        value: Option<String>,
    },
    CreateKey,
    LoadKeys,
}

/// A saved host as the page sent it: an object (zod's `z.object`, which serde's positional arrays are not) of the
/// target's shape.
pub(super) fn target(value: Option<&Value>) -> Result<Target, Fault> {
    let value = value
        .filter(|value| value.is_object())
        .ok_or_else(invalid)?;
    Target::deserialize(value).map_err(|_| invalid())
}

fn parse(raw: &Value) -> Result<Request, Fault> {
    let object = raw.as_object().ok_or_else(invalid)?;
    let string = |name: &str| {
        object
            .get(name)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(invalid)
    };
    let number = |name: &str| object.get(name).and_then(Value::as_f64).ok_or_else(invalid);
    Ok(match string("action")?.as_str() {
        "state" => Request::State,
        "watch" => Request::Watch {
            target: target(object.get("target"))?,
            on: object
                .get("on")
                .and_then(Value::as_bool)
                .ok_or_else(invalid)?,
        },
        "forward" => Request::Forward {
            target: target(object.get("target"))?,
            remote_port: number("remotePort")?,
            local_port: match object.get("localPort") {
                None => None,
                Some(_) => Some(number("localPort")?),
            },
        },
        "stop" => Request::Stop(string("id")?),
        "remove" => Request::Remove(string("id")?),
        "reconnect" => Request::Reconnect(string("id")?),
        "setGrace" => {
            let ms = number("ms")?;
            if ms.fract() != 0.0 || !(GRACE_MIN_MS as f64..=GRACE_MAX_MS as f64).contains(&ms) {
                return Err(invalid());
            }
            Request::SetGrace(ms as u64)
        }
        "forgetHostKey" => Request::ForgetHostKey(target(object.get("target"))?),
        "answer" => {
            let value = match object.get("value") {
                Some(Value::Null) => None,
                Some(Value::String(value)) => Some(value.clone()),
                _ => return Err(invalid()),
            };
            if overlong(value.as_ref()) {
                return Err(invalid());
            }
            Request::Answer {
                id: string("id")?,
                value,
            }
        }
        "createKey" => Request::CreateKey,
        "loadKeys" => Request::LoadKeys,
        _ => return Err(invalid()),
    })
}

/// What a request waits for once its change to the state is made.
enum Tail {
    None,
    Save,
    /// A new forward: saved, then connected.
    SaveAndConnect(String),
    Watch(Target, u64),
    Forget(Target),
    CreateKey,
    LoadKeys,
}

/// `SshForwardStatus`.
#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum Status {
    Connecting,
    Up,
    /// Dropped; the next attempt starts at `at` (epoch ms).
    Retrying {
        at: u64,
        attempt: u32,
        error: String,
    },
    Stopped {
        error: Option<String>,
    },
    /// The server's host key no longer matches the one the person accepted.
    HostKeyChanged {
        detail: String,
    },
}

/// `SshForward`.
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Forward {
    id: String,
    server: String,
    target: Target,
    local_port: Number,
    remote_port: Number,
    status: Status,
}

/// `SshPortWatch`.
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct PortWatch {
    server: String,
    /// Listening TCP ports on the server, ascending.
    ports: Vec<u16>,
    /// Ports that opened since watching began.
    opened: Vec<u16>,
    error: Option<String>,
    /// The first listing has not arrived yet.
    loading: bool,
}

/// `SshToolsState`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct View<'a> {
    forwards: Vec<&'a Forward>,
    watches: Vec<&'a PortWatch>,
    grace_ms: u64,
}

/// One ssh that stays, started.
struct Run {
    id: u64,
    stop: Arc<Notify>,
    /// Turns true once the ssh is gone (it holds its local port until then).
    gone: watch::Receiver<bool>,
}

struct ForwardRuntime {
    forward: Forward,
    /// The person wants it running (saved; restored at launch).
    active: bool,
    child: Option<Run>,
    attempt: u32,
    /// When the forward last dropped while running; reconnecting stops `grace_ms` after it.
    dropped_at: Option<u64>,
    timer: Option<AbortHandle>,
    /// Bumped by every halt (stop, remove, reconnect, close): a connect that sees it changed is stale and ends.
    generation: u64,
    /// The generation whose connect is in flight (before its ssh exists): one connect per generation.
    connecting: Option<u64>,
    /// Every ssh of this forward that has not closed yet, halted ones included: they still hold the local port.
    exits: Vec<(u64, watch::Receiver<bool>)>,
}

/// What a forward's drop leads to.
#[derive(Debug, PartialEq)]
enum Next {
    /// Stopped for good (a changed host key, a refused login, the grace time over): saved so.
    Stopped,
    /// Connect again after this many milliseconds.
    Retry(u64),
}

impl ForwardRuntime {
    fn new(forward: Forward, active: bool) -> ForwardRuntime {
        ForwardRuntime {
            forward,
            active,
            child: None,
            attempt: 0,
            dropped_at: None,
            timer: None,
            generation: 0,
            connecting: None,
            exits: Vec::new(),
        }
    }

    /// The forward's ssh ended by itself at `now`: stop for good, or try again after the next delay.
    fn dropped(&mut self, failure: &Failure, now: u64, grace_ms: u64) -> Next {
        let message = failure.message.clone();
        let status = match failure.kind {
            "hostKeyChanged" => Status::HostKeyChanged { detail: message },
            "refused" => Status::Stopped {
                error: Some(message),
            },
            _ => {
                let since = *self.dropped_at.get_or_insert(now);
                if now.saturating_sub(since) < grace_ms {
                    let delay = retry_delay(self.attempt);
                    self.attempt += 1;
                    self.forward.status = Status::Retrying {
                        at: now + delay,
                        attempt: self.attempt,
                        error: message,
                    };
                    return Next::Retry(delay);
                }
                Status::Stopped {
                    error: Some(message),
                }
            }
        };
        self.active = false;
        self.forward.status = status;
        Next::Stopped
    }
}

struct WatchRuntime {
    /// Which start of the watch this is: a toggle replaces the entry, and what the old one hears is no longer its.
    key: u64,
    watch: PortWatch,
    target: Target,
    /// `None` while the ssh is being started.
    child: Option<Run>,
    /// Starts that failed or dropped since the last listing; picks the wait on `RETRY_DELAYS_MS`.
    attempt: u32,
    /// The start again after a drop, while the toggle stays on.
    timer: Option<AbortHandle>,
}

struct State {
    grace_ms: u64,
    /// The saved forwards were read (a failed read is tried again by the next command).
    loaded: bool,
    closed: bool,
    forwards: Vec<ForwardRuntime>,
    watches: Vec<WatchRuntime>,
    /// Names runs and watch starts.
    next: u64,
}

impl State {
    fn forward(&mut self, id: &str) -> Option<&mut ForwardRuntime> {
        self.forwards
            .iter_mut()
            .find(|runtime| runtime.forward.id == id)
    }

    fn watch(&mut self, key: u64) -> Option<&mut WatchRuntime> {
        self.watches.iter_mut().find(|runtime| runtime.key == key)
    }

    fn next(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    /// Whether a connect of `generation` should end without starting anything.
    fn stale(&mut self, id: &str, generation: u64) -> bool {
        let closed = self.closed;
        self.forward(id)
            .is_none_or(|runtime| closed || !runtime.active || runtime.generation != generation)
    }

    fn view(&self) -> View<'_> {
        View {
            forwards: self
                .forwards
                .iter()
                .map(|runtime| &runtime.forward)
                .collect(),
            watches: self.watches.iter().map(|runtime| &runtime.watch).collect(),
            grace_ms: self.grace_ms,
        }
    }
}

/// Where the windows hear the state and the questions: `pages.broadcast`, or a test's capture.
type Tell = Arc<dyn Fn(&'static str, Value) + Send + Sync>;

pub(super) struct SshTools {
    user_data: PathBuf,
    /// The connection that opened it: its end ends the tools (`close_for`).
    owner: Option<Events>,
    /// Main's variables over the core's spawn environment (`envSinceStart`).
    own_env: Mutex<BTreeMap<String, String>>,
    /// A test's `How`, in place of the one read from the environment.
    fixed: Option<How>,
    askpass: Mutex<Option<Arc<Askpass>>>,
    state: Mutex<State>,
    /// One read of the saved forwards at a time.
    loading: tokio::sync::Mutex<()>,
    /// The turn of the last request taken: the next one changes the state once it has.
    order: Mutex<Option<oneshot::Receiver<()>>>,
    /// One save at a time, each of the state as it is when it writes: the newest change is the one that stays.
    saving: tokio::sync::Mutex<()>,
    /// Which local port is free: `free_port`, or a test's.
    free: fn(u16) -> Result<u16, Fault>,
    tell: Tell,
}

static OPEN: LazyLock<Mutex<Option<Arc<SshTools>>>> = LazyLock::new(Mutex::default);

/// The tools for `user_data`, opened unless they run: a second start (main's start and a core's `ready`) only takes
/// main's newest variables.
pub(super) fn open(
    user_data: PathBuf,
    env: BTreeMap<String, String>,
    owner: &Events,
) -> Arc<SshTools> {
    let mut open = OPEN.relock();
    if let Some(tools) = open.as_ref()
        && tools.user_data == user_data
    {
        *tools.own_env.relock() = env;
        return Arc::clone(tools);
    }
    let tools = Arc::new(SshTools::new(
        user_data,
        env,
        None,
        Some(owner.clone()),
        Arc::new(crate::ipc::pages::broadcast),
    ));
    if let Some(old) = open.replace(Arc::clone(&tools)) {
        old.dispose();
    }
    tools
}

/// The running tools.
pub(super) fn current() -> Option<Arc<SshTools>> {
    OPEN.relock().clone()
}

/// Main is done with the tools (a quit, a test's end).
pub(super) fn close() {
    let closed = OPEN.relock().take();
    if let Some(tools) = closed {
        tools.dispose();
    }
}

/// The tools end with the connection that opened them, unless they report to another one too.
pub(super) fn close_for(events: &Events) {
    let closed = {
        let mut open = OPEN.relock();
        let ending = open.as_ref().is_some_and(|tools| {
            tools
                .owner
                .as_ref()
                .is_some_and(|owner| !owner.reaches_another(events))
        });
        if ending { open.take() } else { None }
    };
    if let Some(tools) = closed {
        tools.dispose();
    }
}

/// Connects in flight and ended ssh processes that have not closed yet, of every tools ever opened.
static IN_FLIGHT: LazyLock<watch::Sender<usize>> = LazyLock::new(|| watch::channel(0).0);

/// Held while a piece of background work runs.
struct Flight;

impl Flight {
    fn new() -> Flight {
        IN_FLIGHT.send_modify(|count| *count += 1);
        Flight
    }
}

impl Drop for Flight {
    fn drop(&mut self) {
        IN_FLIGHT.send_modify(|count| *count -= 1);
    }
}

fn background(work: impl Future<Output = ()> + Send + 'static) {
    let flight = Flight::new();
    tokio::spawn(async move {
        work.await;
        drop(flight);
    });
}

/// Resolves once no connect or watch start is in flight and every ssh the tools ended has closed (`ssh.toolsSettled`):
/// a negative claim ("no ssh starts", "no loop keeps running") is then a fact to check, not a wait.
pub(super) async fn settled() {
    let _ = IN_FLIGHT.subscribe().wait_for(|count| *count == 0).await;
}

/// Asks a run to end and tracks it until it has closed.
fn end_run(run: Run) {
    run.stop.notify_one();
    let mut gone = run.gone;
    background(async move {
        let _ = gone.wait_for(|gone| *gone).await;
    });
}

/// Whether the local port `wanted` is free (`plan` names it back), asking `asks` more times `OWN_PORT_RELEASE` apart
/// while it reads taken; `None` once `stale`.
async fn ask_free(
    wanted: f64,
    asks: u32,
    plan: impl Fn() -> Result<u16, Fault>,
    stale: impl Fn() -> bool,
) -> Result<Option<bool>, Fault> {
    for ask in 0..=asks {
        if ask > 0 {
            tokio::time::sleep(OWN_PORT_RELEASE).await;
        }
        if stale() {
            return Ok(None);
        }
        if f64::from(plan()?) == wanted {
            return Ok(Some(true));
        }
    }
    Ok(Some(false))
}

impl SshTools {
    fn new(
        user_data: PathBuf,
        own_env: BTreeMap<String, String>,
        fixed: Option<How>,
        owner: Option<Events>,
        tell: Tell,
    ) -> SshTools {
        SshTools {
            user_data,
            owner,
            own_env: Mutex::new(own_env),
            fixed,
            askpass: Mutex::default(),
            state: Mutex::new(State {
                grace_ms: GRACE_DEFAULT_MS,
                loaded: false,
                closed: false,
                forwards: Vec::new(),
                watches: Vec::new(),
                next: 0,
            }),
            loading: tokio::sync::Mutex::new(()),
            order: Mutex::default(),
            saving: tokio::sync::Mutex::new(()),
            free: free_port,
            tell,
        }
    }

    /// How to run ssh now: the core's spawn environment with main's variables over it.
    pub(super) async fn how(&self) -> How {
        if let Some(how) = &self.fixed {
            return how.clone();
        }
        let own = self.own_env.relock().clone();
        How::of(crate::run::over_spawn_env(&own).await, &self.user_data)
    }

    /// The questions waiting now.
    pub(super) fn prompts(&self) -> Vec<Prompt> {
        self.askpass
            .relock()
            .as_ref()
            .map(|askpass| askpass.prompts())
            .unwrap_or_default()
    }

    fn tell_state(&self, state: &State) {
        if let Ok(value) = serde_json::to_value(state.view()) {
            (self.tell)(SSH_TOOLS_STATE, value);
        }
    }

    fn set_status(&self, state: &mut State, id: &str, status: Status) {
        if let Some(runtime) = state.forward(id) {
            runtime.forward.status = status;
            self.tell_state(state);
        }
    }

    /// The listener for questions, started by the first run.
    fn askpass(&self) -> Result<Arc<Askpass>, Fault> {
        let mut slot = self.askpass.relock();
        if self.state.relock().closed {
            return Err(super::closed_fault());
        }
        if let Some(askpass) = &*slot {
            return Ok(Arc::clone(askpass));
        }
        let tell = Arc::clone(&self.tell);
        let askpass = Askpass::start(PROMPT_TIMEOUT, move |prompts| {
            if let Ok(value) = serde_json::to_value(prompts) {
                tell(SSH_TOOLS_PROMPT, value);
            }
        })
        .map_err(listen_fault)?;
        Ok(Arc::clone(slot.insert(Arc::new(askpass))))
    }

    /// Reads the saved forwards once and starts the ones that were running (launch restore); a read that failed is
    /// tried again by the next call, and nothing is saved over the file meanwhile.
    pub(super) async fn ensure_loaded(self: &Arc<Self>) -> Result<(), Fault> {
        let _one = self.loading.lock().await;
        if self.state.relock().loaded {
            return Ok(());
        }
        let user_data = self.user_data.clone();
        let saved = blocking(move || store::load_from(&user_data)).await?;
        let mut state = self.state.relock();
        state.loaded = true;
        let Some(saved) = saved.filter(|_| !state.closed) else {
            return Ok(());
        };
        state.grace_ms = u64::from(saved.grace_ms);
        let mut active = Vec::new();
        for row in saved.forwards {
            if row.active {
                active.push(row.id.clone());
            }
            let forward = Forward {
                id: row.id,
                server: row.server,
                target: row.target,
                local_port: row.local_port,
                remote_port: row.remote_port,
                status: Status::Stopped { error: None },
            };
            state
                .forwards
                .push(ForwardRuntime::new(forward, row.active));
        }
        for id in active {
            self.connect(&mut state, &id);
        }
        self.tell_state(&state);
        Ok(())
    }

    /// One request of the page; answers the whole state. Taken in the order the requests are made (the page's lane
    /// makes them one after another, each running beside the ones before once it is taken): each change to the state
    /// happens before the next request's, as main took them in one thread; what it waits for after (a save, a watch's
    /// start, an ssh-keygen) runs beside the next.
    pub(super) fn command(
        self: &Arc<Self>,
        raw: Value,
    ) -> impl Future<Output = Result<Value, Fault>> + Send + use<> {
        let (turn, after) = oneshot::channel::<()>();
        let before = self.order.relock().replace(after);
        let tools = Arc::clone(self);
        async move {
            let tail = {
                // A request before this one that ended or was dropped lets it go too.
                if let Some(before) = before {
                    let _ = before.await;
                }
                let _turn = turn;
                tools.ensure_loaded().await?;
                tools.begin(parse(&raw)?)?
            };
            tools.finish(tail).await?;
            let state = tools.state.relock();
            tools.tell_state(&state);
            serde_json::to_value(state.view()).map_err(Fault::internal)
        }
    }

    /// A request's change to the state, in one step.
    fn begin(self: &Arc<Self>, request: Request) -> Result<Tail, Fault> {
        Ok(match request {
            Request::State => Tail::None,
            Request::Watch { target, on: true } => {
                let key = self.watch_entry(&target, 0);
                Tail::Watch(target, key)
            }
            Request::Watch { target, on: false } => {
                unwatch(&mut self.state.relock(), target.name());
                Tail::None
            }
            Request::Forward {
                target,
                remote_port,
                local_port,
            } => self.forward(target, remote_port, local_port.unwrap_or(remote_port))?,
            Request::Reconnect(id) => {
                let mut state = self.state.relock();
                let runtime = state.forward(&id).ok_or_else(unknown_forward)?;
                runtime.active = true;
                runtime.dropped_at = None;
                runtime.attempt = 0;
                halt(runtime);
                self.connect(&mut state, &id);
                Tail::Save
            }
            Request::Stop(id) => self.stop(&id, false)?,
            Request::Remove(id) => self.stop(&id, true)?,
            Request::SetGrace(ms) => {
                self.state.relock().grace_ms = ms;
                Tail::Save
            }
            Request::ForgetHostKey(target) => Tail::Forget(target),
            Request::Answer { id, value } => {
                let askpass = self.askpass.relock().clone();
                if let Some(askpass) = askpass {
                    askpass.answer(&id, value);
                }
                Tail::None
            }
            Request::CreateKey => Tail::CreateKey,
            Request::LoadKeys => Tail::LoadKeys,
        })
    }

    /// What a request waits for once its change is made.
    async fn finish(self: &Arc<Self>, tail: Tail) -> Result<(), Fault> {
        match tail {
            Tail::None => Ok(()),
            Tail::Save => self.save().await,
            Tail::SaveAndConnect(id) => {
                self.save().await?;
                self.connect(&mut self.state.relock(), &id);
                Ok(())
            }
            Tail::Watch(target, key) => self.start_watch(target, key).await,
            Tail::Forget(target) => self.forget_host_key(target).await,
            // The Settings buttons "Create a key" and "Add keys to the agent": the app runs ssh-keygen and ssh-add.
            Tail::CreateKey => make_key(&self.how().await, Scope::detached()).await,
            Tail::LoadKeys => super::add_keys(&self.how().await, Scope::detached()).await,
        }
    }

    /// The person stops the forward `id`, or removes it.
    fn stop(&self, id: &str, remove: bool) -> Result<Tail, Fault> {
        let mut state = self.state.relock();
        let runtime = state.forward(id).ok_or_else(unknown_forward)?;
        runtime.active = false;
        halt(runtime);
        self.set_status(&mut state, id, Status::Stopped { error: None });
        if remove {
            state.forwards.retain(|runtime| runtime.forward.id != id);
        }
        Ok(Tail::Save)
    }

    /// The computer woke, was unlocked or came back online: a forward waiting to reconnect, or a ports watch waiting to
    /// start again, goes now with a fresh budget, since the drop was the sleep's and not the server's.
    pub(super) fn wake(self: &Arc<Self>) {
        let mut state = self.state.relock();
        if state.closed {
            return;
        }
        let waiting: Vec<String> = state
            .forwards
            .iter_mut()
            .filter(|runtime| runtime.active && runtime.child.is_none() && runtime.timer.is_some())
            .map(|runtime| {
                runtime.attempt = 0;
                runtime.dropped_at = None;
                runtime.forward.id.clone()
            })
            .collect();
        for id in waiting {
            self.connect(&mut state, &id);
        }
        for runtime in &state.watches {
            if runtime.timer.is_some() {
                let (tools, target) = (Arc::clone(self), runtime.target.clone());
                background(async move {
                    let _ = tools.watch(target, 0).await;
                });
            }
        }
    }

    /// Ends every forward and watch and the listener for questions, for good. Runs still end in the background.
    fn dispose(&self) {
        {
            let mut state = self.state.relock();
            if state.closed {
                return;
            }
            state.closed = true;
            for runtime in &mut state.forwards {
                halt(runtime);
            }
            let names: Vec<String> = state
                .watches
                .iter()
                .map(|runtime| runtime.watch.server.clone())
                .collect();
            for name in names {
                unwatch(&mut state, &name);
            }
        }
        let askpass = self.askpass.relock().take();
        if let Some(askpass) = askpass {
            askpass.close();
        }
    }

    async fn save(&self) -> Result<(), Fault> {
        let _one = self.saving.lock().await;
        let saved = {
            let state = self.state.relock();
            Store {
                grace_ms: state.grace_ms as u32,
                forwards: state
                    .forwards
                    .iter()
                    .map(|runtime| store::Forward {
                        id: runtime.forward.id.clone(),
                        server: runtime.forward.server.clone(),
                        target: runtime.forward.target.clone(),
                        local_port: runtime.forward.local_port.clone(),
                        remote_port: runtime.forward.remote_port.clone(),
                        active: runtime.active,
                    })
                    .collect(),
            }
        };
        let user_data = self.user_data.clone();
        blocking(move || store::write(&user_data, &saved)).await
    }

    /// For the places nobody awaits (a drop, a background connect): a failed save fails nothing else.
    fn save_later(self: &Arc<Self>) {
        let tools = Arc::clone(self);
        background(async move {
            let _ = tools.save().await;
        });
    }

    fn plan(&self, target: &Target, remote_port: f64, local_port: f64) -> Result<u16, Fault> {
        plan_by(target, remote_port, local_port, self.free)
    }

    /// A new forward, or the one of the same server and remote port wanted running again.
    fn forward(
        self: &Arc<Self>,
        target: Target,
        remote_port: f64,
        local_port: f64,
    ) -> Result<Tail, Fault> {
        // A host, a user, a key path or a port that is none is refused here, and a free local port named.
        let free = self.plan(&target, remote_port, local_port)?;
        let remote = rules::port(remote_port)?;
        let mut state = self.state.relock();
        let existing = state.forwards.iter_mut().find(|runtime| {
            runtime.forward.server == target.name()
                && runtime.forward.remote_port.as_f64() == Some(remote_port)
        });
        if let Some(runtime) = existing {
            runtime.forward.target = target;
            runtime.active = true;
            runtime.dropped_at = None;
            runtime.attempt = 0;
            if runtime.child.is_none() && runtime.timer.is_none() {
                let id = runtime.forward.id.clone();
                self.connect(&mut state, &id);
            }
            return Ok(Tail::Save);
        }
        let id = random_hex(8).map_err(|error| Fault::io(error.to_string()))?;
        let forward = Forward {
            id: id.clone(),
            server: target.name().to_owned(),
            target,
            local_port: Number::from(free),
            remote_port: Number::from(remote),
            status: Status::Connecting,
        };
        state.forwards.push(ForwardRuntime::new(forward, true));
        Ok(Tail::SaveAndConnect(id))
    }

    /// Starts connecting the forward `id` unless its ssh runs or this generation's connect is in flight: the status
    /// says so at once, the rest goes on in the background. Never fails: a failure becomes the forward's stopped status.
    fn connect(self: &Arc<Self>, state: &mut State, id: &str) {
        let Some(runtime) = state.forward(id) else {
            return;
        };
        let generation = runtime.generation;
        if runtime.child.is_some() || runtime.connecting == Some(generation) {
            return;
        }
        runtime.connecting = Some(generation);
        if let Some(timer) = runtime.timer.take() {
            timer.abort();
        }
        // A halted ssh still holds the local port until it has closed.
        let after_own_ssh = !runtime.exits.is_empty();
        self.set_status(state, id, Status::Connecting);
        let (tools, id) = (Arc::clone(self), id.to_owned());
        background(async move {
            let outcome = tools.connecting(&id, generation, after_own_ssh).await;
            let stopped = outcome.err().is_some_and(|fault| {
                let mut state = tools.state.relock();
                if state.stale(&id, generation) {
                    return false;
                }
                if let Some(runtime) = state.forward(&id) {
                    runtime.active = false;
                }
                let error = Some(fault.message);
                tools.set_status(&mut state, &id, Status::Stopped { error });
                true
            });
            if stopped {
                let _ = tools.save().await;
            }
            if let Some(runtime) = tools.state.relock().forward(&id)
                && runtime.connecting == Some(generation)
            {
                runtime.connecting = None;
            }
        });
    }

    async fn connecting(
        self: &Arc<Self>,
        id: &str,
        generation: u64,
        after_own_ssh: bool,
    ) -> Result<(), Fault> {
        loop {
            let exits: Vec<watch::Receiver<bool>> = match self.state.relock().forward(id) {
                Some(runtime) => runtime.exits.iter().map(|(_, gone)| gone.clone()).collect(),
                None => Vec::new(),
            };
            if exits.is_empty() {
                break;
            }
            for mut gone in exits {
                let _ = gone.wait_for(|gone| *gone).await;
            }
        }
        let (target, remote, local, saved_port) = {
            let mut state = self.state.relock();
            if state.stale(id, generation) {
                return Ok(());
            }
            let Some(runtime) = state.forward(id) else {
                return Ok(());
            };
            let forward = &runtime.forward;
            (
                forward.target.clone(),
                forward.remote_port.as_f64().unwrap_or(f64::NAN),
                forward.local_port.as_f64().unwrap_or(f64::NAN),
                forward.local_port.to_string(),
            )
        };
        // The saved local port may have been taken while it was down. Behind an ssh of this forward that just closed it
        // may still read taken for a moment (Windows frees a dead process's listener a little after its exit, ci run
        // 43432214532): ask again for a short while before calling it someone else's.
        let asks = if after_own_ssh {
            OWN_PORT_RELEASE_ASKS
        } else {
            0
        };
        let free = ask_free(
            local,
            asks,
            || self.plan(&target, remote, local),
            || self.state.relock().stale(id, generation),
        )
        .await?;
        match free {
            None => return Ok(()),
            Some(true) => {}
            Some(false) => {
                {
                    let mut state = self.state.relock();
                    if state.stale(id, generation) {
                        return Ok(());
                    }
                    if let Some(runtime) = state.forward(id) {
                        runtime.active = false;
                    }
                    let error = Some(format!("Local port {saved_port} is in use"));
                    self.set_status(&mut state, id, Status::Stopped { error });
                }
                let _ = self.save().await;
                return Ok(());
            }
        }
        let (local_port, remote_port) = (rules::port(local)?, rules::port(remote)?);
        let destination = target.destination()?;
        let how = self.how().await;
        let config = config_of(&how).await?;
        let askpass = self.askpass()?;
        let mut state = self.state.relock();
        if state.stale(id, generation) {
            return Ok(());
        }
        let run_id = state.next();
        let (gone_tx, gone) = watch::channel(false);
        let stop = Arc::new(Notify::new());
        let (heard_tools, ended_tools) = (Arc::downgrade(self), Arc::downgrade(self));
        let (heard_id, ended_id) = (id.to_owned(), id.to_owned());
        launch(
            &how,
            config,
            askpass,
            &destination,
            Stays::Forward { local_port },
            destination.forward_args(local_port, remote_port),
            Arc::clone(&stop),
            move |heard| {
                if let (Heard::Up, Some(tools)) = (heard, heard_tools.upgrade()) {
                    tools.forward_up(&heard_id, run_id);
                }
            },
            move |failure| {
                if let Some(tools) = ended_tools.upgrade() {
                    tools.forward_exited(&ended_id, run_id, &failure);
                }
                let _ = gone_tx.send(true);
            },
        )?;
        if let Some(runtime) = state.forward(id) {
            runtime.exits.push((run_id, gone.clone()));
            runtime.child = Some(Run {
                id: run_id,
                stop,
                gone,
            });
        }
        Ok(())
    }

    fn forward_up(&self, id: &str, run: u64) {
        let mut state = self.state.relock();
        let Some(runtime) = state.forward(id) else {
            return;
        };
        if runtime.child.as_ref().map(|child| child.id) != Some(run)
            || runtime.forward.status == Status::Up
        {
            return;
        }
        runtime.attempt = 0;
        runtime.dropped_at = None;
        self.set_status(&mut state, id, Status::Up);
    }

    fn forward_exited(self: &Arc<Self>, id: &str, run: u64, failure: &Failure) {
        let mut state = self.state.relock();
        let grace_ms = state.grace_ms;
        let Some(runtime) = state.forward(id) else {
            return;
        };
        runtime.exits.retain(|(exited, _)| *exited != run);
        if runtime.child.as_ref().map(|child| child.id) != Some(run) {
            return;
        }
        runtime.child = None;
        if !runtime.active {
            return;
        }
        match runtime.dropped(failure, now_ms(), grace_ms) {
            Next::Stopped => {
                self.tell_state(&state);
                drop(state);
                self.save_later();
            }
            Next::Retry(delay) => {
                let (tools, again) = (Arc::downgrade(self), id.to_owned());
                runtime.timer = Some(
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(delay)).await;
                        if let Some(tools) = tools.upgrade() {
                            let mut state = tools.state.relock();
                            if let Some(runtime) = state.forward(&again) {
                                runtime.timer = None;
                            }
                            tools.connect(&mut state, &again);
                        }
                    })
                    .abort_handle(),
                );
                self.tell_state(&state);
            }
        }
    }

    /// Starts watching `target`'s ports in place of any watch of it. A target that is no host fails the command;
    /// a start that fails otherwise is the watch's error, and it starts again on the forwards' ladder.
    async fn watch(self: &Arc<Self>, target: Target, attempt: u32) -> Result<(), Fault> {
        let key = self.watch_entry(&target, attempt);
        self.start_watch(target, key).await
    }

    /// The watch's entry, in place of any watch of the server, before its ssh starts: a toggle off (or another toggle
    /// on) during the start finds it.
    fn watch_entry(&self, target: &Target, attempt: u32) -> u64 {
        let mut state = self.state.relock();
        unwatch(&mut state, target.name());
        let key = state.next();
        state.watches.push(WatchRuntime {
            key,
            watch: PortWatch {
                server: target.name().to_owned(),
                ports: Vec::new(),
                opened: Vec::new(),
                error: None,
                loading: true,
            },
            target: target.clone(),
            child: None,
            attempt,
            timer: None,
        });
        key
    }

    async fn start_watch(self: &Arc<Self>, target: Target, key: u64) -> Result<(), Fault> {
        match self.launch_watch(target, key).await {
            Ok(()) => Ok(()),
            Err(fault) if fault.code == "invalid_request" => {
                self.state
                    .relock()
                    .watches
                    .retain(|runtime| runtime.key != key);
                Err(fault)
            }
            Err(fault) => {
                let mut state = self.state.relock();
                self.watch_dropped(&mut state, key, fault.message);
                Ok(())
            }
        }
    }

    async fn launch_watch(self: &Arc<Self>, target: Target, key: u64) -> Result<(), Fault> {
        let destination = target.destination()?;
        let how = self.how().await;
        let config = config_of(&how).await?;
        let askpass = self.askpass()?;
        let mut state = self.state.relock();
        let run_id = state.next();
        if state.watch(key).is_none() {
            return Ok(());
        }
        let (gone_tx, gone) = watch::channel(false);
        let stop = Arc::new(Notify::new());
        let (heard_tools, ended_tools): (Weak<SshTools>, Weak<SshTools>) =
            (Arc::downgrade(self), Arc::downgrade(self));
        launch(
            &how,
            config,
            askpass,
            &destination,
            Stays::Watch,
            destination.watch_args(POLL_SECONDS),
            Arc::clone(&stop),
            move |heard| {
                if let (Heard::Ports { ports, opened }, Some(tools)) =
                    (heard, heard_tools.upgrade())
                {
                    tools.watch_listed(key, ports, opened);
                }
            },
            move |failure| {
                if let Some(tools) = ended_tools.upgrade() {
                    tools.watch_exited(key, run_id, failure);
                }
                let _ = gone_tx.send(true);
            },
        )?;
        if let Some(runtime) = state.watch(key) {
            runtime.child = Some(Run {
                id: run_id,
                stop,
                gone,
            });
        }
        Ok(())
    }

    /// The core tells a listing only when it differs from the one before.
    fn watch_listed(&self, key: u64, ports: &[u16], opened: &[u16]) {
        let mut state = self.state.relock();
        let Some(runtime) = state.watch(key) else {
            return;
        };
        runtime.attempt = 0;
        runtime.watch.ports = ports.to_vec();
        runtime.watch.opened = opened.to_vec();
        runtime.watch.loading = false;
        runtime.watch.error = None;
        self.tell_state(&state);
    }

    fn watch_exited(self: &Arc<Self>, key: u64, run: u64, failure: Failure) {
        let mut state = self.state.relock();
        let Some(runtime) = state.watch(key) else {
            return;
        };
        if runtime.child.as_ref().map(|child| child.id) != Some(run) {
            return;
        }
        runtime.child = None;
        self.watch_dropped(&mut state, key, failure.message);
    }

    /// The watch's ssh failed to start or ended by itself: show why, and start it again on the forwards' ladder.
    fn watch_dropped(self: &Arc<Self>, state: &mut State, key: u64, error: String) {
        let closed = state.closed;
        let Some(runtime) = state.watch(key) else {
            return;
        };
        runtime.watch.loading = false;
        runtime.watch.error = Some(error);
        let delay = retry_delay(runtime.attempt);
        if !closed {
            let tools = Arc::downgrade(self);
            runtime.timer = Some(
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(delay)).await;
                    let Some(tools) = tools.upgrade() else { return };
                    let again = tools
                        .state
                        .relock()
                        .watch(key)
                        .map(|runtime| (runtime.target.clone(), runtime.attempt + 1));
                    if let Some((target, attempt)) = again {
                        background(async move {
                            let _ = tools.watch(target, attempt).await;
                        });
                    }
                })
                .abort_handle(),
            );
        }
        self.tell_state(state);
    }

    /// C147: drop the target's and every hop's saved key from Momo's known_hosts.
    async fn forget_host_key(&self, target: Target) -> Result<(), Fault> {
        let name = target.name().to_owned();
        forget(&self.how().await, Scope::detached(), target).await?;
        let mut state = self.state.relock();
        let changed: Vec<String> = state
            .forwards
            .iter()
            .filter(|runtime| {
                runtime.forward.server == name
                    && matches!(runtime.forward.status, Status::HostKeyChanged { .. })
            })
            .map(|runtime| runtime.forward.id.clone())
            .collect();
        for id in changed {
            self.set_status(&mut state, &id, Status::Stopped { error: None });
        }
        Ok(())
    }
}

/// Ends the forward's ssh and voids any connect in flight.
fn halt(runtime: &mut ForwardRuntime) {
    runtime.generation += 1;
    if let Some(timer) = runtime.timer.take() {
        timer.abort();
    }
    if let Some(child) = runtime.child.take() {
        end_run(child);
    }
}

fn unwatch(state: &mut State, server: &str) {
    let Some(at) = state
        .watches
        .iter()
        .position(|runtime| runtime.watch.server == server)
    else {
        return;
    };
    let runtime = state.watches.remove(at);
    if let Some(timer) = runtime.timer {
        timer.abort();
    }
    if let Some(child) = runtime.child {
        end_run(child);
    }
}

#[cfg(test)]
#[path = "tools_tests.rs"]
mod tests;
