//! The control socket's server side (was `src/main/control-socket/{server,endpoint,events,router}.ts`): anything on
//! this computer that holds the token (a terminal omp, a script, another agent CLI) drives Momo the way its own
//! agents do with the `momo_*` tools. The `momo` CLI (`crates/cli`) is its client; the wire between them is
//! `src/shared/control-protocol.ts` as main spelled it, kept byte for byte.
//!
//! Here: the folder, token and endpoint file (`endpoint`), the listener (`listen`), a connection's framing, auth and
//! limits (`conn`), the requests with their waits and timeouts (`router`), the event ring (`events`). What a tool
//! call does and which session a name means stay main's, where the agent-control service lives: `link` is how this
//! side asks it.
//!
//! The synchronous `controlEndpoint` hub reserves the address and returns the spawn locators. `control.listen`
//! prepares the private folder and token, binds, then publishes `endpoint.json`. Main relays backend replies
//! and activity through `control.push` and holds `control.closed` to notice a dead core. Closing the listener
//! (`control.close` or stdin EOF) removes its socket and published endpoint.

mod cli_install;
pub mod conn;
pub mod desktop;
mod endpoint;
mod events;
mod frame;
pub use momo_base::control::js;
#[cfg(test)]
mod js_tests;
mod launch;
pub use launch::{KIND as LAUNCH, spawn_env};
mod link;
mod listen;
pub mod requests;
mod router;
pub mod session;
mod terminals;
#[cfg(test)]
mod tests;

use crate::relock::Relock;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use tokio::sync::watch;

use crate::agentctl::service::text::waits;
use crate::agentctl::service::types::{ControlTab, TabStatus};
use crate::ipc::{Handled, IpcContext};
use crate::server::{Call, Events, Fault, Registry, Reply};
use link::{Ask, Link, Push};
use listen::Listening;

/// The complete UTF-8 socket path must leave one byte for NUL in macOS sun_path.
/// Keep scratch leases and TMPDIR untouched. Use a private fallback inside the sticky system temp.
pub(crate) fn socket_temp_path(relative: &str) -> std::io::Result<String> {
    use std::{io, path::Path};
    let name = Path::new(relative);
    if !name
        .components()
        .all(|c| matches!(c, std::path::Component::Normal(_)))
    {
        return Err(io::Error::other("Invalid Momo socket name"));
    }
    let path = std::env::temp_dir().join(name);
    if path.is_absolute()
        && let Some(text) = path.to_str()
        && text.len() < 104
    {
        return Ok(text.to_owned());
    }
    #[cfg(unix)]
    {
        use std::{
            fs,
            os::unix::fs::{DirBuilderExt, MetadataExt},
        };
        #[cfg(target_os = "macos")]
        let (temp, uid) = (Path::new("/private/tmp"), crate::sys::own_uid());
        #[cfg(not(target_os = "macos"))]
        let (temp, uid) = (Path::new("/tmp"), fs::metadata("/proc/self")?.uid());
        let shared = fs::symlink_metadata(temp)?;
        if !shared.is_dir() || shared.uid() != 0 || shared.mode() & 0o1000 == 0 {
            return Err(io::Error::other(
                "Unsafe system temporary directory for Momo sockets",
            ));
        }
        let dir = temp.join(format!("momo-sockets-{uid}"));
        if let Err(error) = fs::DirBuilder::new().mode(0o700).create(&dir)
            && error.kind() != io::ErrorKind::AlreadyExists
        {
            return Err(error);
        }
        let meta = fs::symlink_metadata(&dir)?;
        if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o077 != 0 {
            return Err(io::Error::other(
                "Unsafe private directory for Momo sockets",
            ));
        }
        let short = dir.join(name).to_string_lossy().into_owned();
        if short.len() < 104 {
            return Ok(short);
        }
    }
    Err(io::Error::other(
        "Momo socket path exceeds the 103-byte limit",
    ))
}

/// A session as the waits see it. `blocked`: it waits on the person; `working`: a turn runs; `idle`: neither;
/// `starting`: its omp is on its way; `stopped`: its omp exited or failed.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionState {
    Working,
    Blocked,
    Idle,
    Starting,
    Stopped,
}

impl SessionState {
    pub fn of(status: TabStatus, working: bool, waiting: bool) -> Self {
        if waiting {
            return Self::Blocked;
        }
        match status {
            TabStatus::Starting | TabStatus::Restarting | TabStatus::Waiting => Self::Starting,
            TabStatus::Error | TabStatus::Exited => Self::Stopped,
            TabStatus::Asleep | TabStatus::Ready | TabStatus::Running if working => Self::Working,
            TabStatus::Asleep | TabStatus::Ready | TabStatus::Running => Self::Idle,
        }
    }
}

/// One open session agents may see.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct View {
    pub session: String,
    pub title: String,
    pub state: SessionState,
}

impl From<ControlTab> for View {
    fn from(tab: ControlTab) -> Self {
        let state = SessionState::of(tab.status, tab.busy || tab.resuming, waits(&tab));
        Self {
            session: tab.tab_id,
            title: if tab.title.is_empty() {
                tab.task.unwrap_or_default()
            } else {
                tab.title
            },
            state,
        }
    }
}

/// Pool facts captured with one push. No card, plan, prompt or caller payload is needed.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TabSnapshot {
    tab_id: String,
    title: String,
    status: TabStatus,
    busy: bool,
    hidden: bool,
    resuming: bool,
    has_ask: bool,
}

impl TabSnapshot {
    fn visible(self) -> Option<View> {
        (!self.hidden).then(|| View {
            session: self.tab_id,
            title: self.title,
            state: SessionState::of(self.status, self.busy || self.resuming, self.has_ask),
        })
    }
}

/// What a tab did, as main's pool tells it (`TabActivity`): `busy`, `ask`, `idle`, `released`, and others that only
/// say "look at the sessions again".
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Activity {
    #[serde(rename = "type")]
    pub kind: String,
    pub tab_id: String,
    pub request_id: Option<String>,
    pub text: Option<String>,
    pub stop_reason: Option<String>,
}

/// A process outside Momo on one connection (main's `OutsideCaller`).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Caller {
    #[serde(rename = "localSession", skip_serializing_if = "Option::is_none")]
    pub local_session: Option<String>,
    pub id: String,
    pub name: String,
    pub title: String,
    pub cwd: String,
}

impl Caller {
    fn request_scope(&self) -> String {
        if self.local_session.is_some() {
            format!("tab:{}", self.id)
        } else {
            self.name.clone()
        }
    }
}

/// The server's limits and beats. Main sends none of them; its tests shorten them.
#[derive(Clone, Copy, Debug)]
pub struct Tuning {
    /// The first line must be the hello within this.
    pub hello_timeout_ms: u64,
    /// Connections at once; the next is turned away.
    pub max_connections: usize,
    /// A connection's requests running at once.
    pub max_in_flight: usize,
    /// A wait asks for the sessions on this beat: a plan proposal raises no activity.
    pub poll_ms: u64,
    /// How long a send-and-wait waits to see the session start working (or ask) before `agent_prompt_stalled`.
    pub start_wait_ms: u64,
    /// The event ring's size.
    pub event_capacity: usize,
    /// The event stream asks for the sessions on this beat.
    pub event_poll_ms: u64,
}

impl Default for Tuning {
    fn default() -> Tuning {
        Tuning {
            hello_timeout_ms: 10_000,
            max_connections: 64,
            max_in_flight: 16,
            poll_ms: 500,
            start_wait_ms: 5_000,
            event_capacity: 1024,
            event_poll_ms: 1_000,
        }
    }
}

/// A listening control socket, by the number main gave it.
struct Server {
    queue: Option<Arc<desktop::Queue>>,
    link: Arc<Link>,
    /// None while it binds: the server is registered first, so a push for a connection it already took finds it.
    listening: Option<Listening>,
    path: String,
    /// The folder `endpoint.json` was published in.
    published: Option<String>,
    /// Where its asks go: the `serve` whose input's end closes it.
    events: Events,
    /// Set once it closed, for the request main holds on it (`control.closed`).
    closed: Arc<watch::Sender<bool>>,
}

static SERVERS: LazyLock<Mutex<HashMap<u64, Server>>> = LazyLock::new(Default::default);
static START_FAILURE: LazyLock<Mutex<Option<String>>> = LazyLock::new(Default::default);

fn servers() -> MutexGuard<'static, HashMap<u64, Server>> {
    SERVERS.relock()
}

#[derive(Deserialize)]
struct SetFailureParams {
    failure: Option<String>,
}

/// Direct core IPC `control-socket:failure`: returns the latest startup failure message or `null`.
pub fn ipc_start_failure(_ctx: IpcContext, _args: Vec<serde_json::Value>) -> Handled {
    Box::pin(async move {
        let value = START_FAILURE.relock().clone();
        Ok(Some(match value {
            Some(message) => serde_json::Value::String(message),
            None => serde_json::Value::Null,
        }))
    })
}

pub fn register(registry: &mut Registry) {
    momo_base::handle!(registry, "control.setFailure", |call| async move {
        let SetFailureParams { failure } = call.params()?;
        *START_FAILURE.relock() = failure;
        Reply::json(&serde_json::Value::Null)
    });
    registry.add("control.installCli", |call| {
        Box::pin(cli_install::install(call))
    });
    registry.add("control.removeCli", |call| {
        Box::pin(cli_install::remove(call))
    });
    registry.add("control.prepareDir", |call| Box::pin(prepare_dir(call)));
    registry.add("control.token", |call| Box::pin(token(call)));
    registry.add("control.listen", |call| Box::pin(listen(call)));
    registry.add("control.close", |call| Box::pin(close(call)));
    registry.add("control.closed", |call| Box::pin(closed(call)));
    registry.add("control.push", |call| Box::pin(push(call)));
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Fault> + Send + 'static,
) -> Result<T, Fault> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| Fault::new("internal", "The control folder call panicked"))?
}

#[derive(Deserialize)]
struct DirParams {
    dir: String,
    uid: Option<u32>,
    #[serde(default)]
    exposed: bool,
}

#[derive(Serialize)]
struct Repaired {
    repaired: bool,
}

async fn prepare_dir(call: Call) -> Result<Reply, Fault> {
    let params: DirParams = call.params()?;
    let repaired = blocking(move || endpoint::prepare_dir(&params.dir, params.uid)).await?;
    Reply::json(&Repaired { repaired })
}

#[derive(Serialize)]
struct Token {
    token: String,
}

async fn token(call: Call) -> Result<Reply, Fault> {
    let params: DirParams = call.params()?;
    let token = blocking(move || endpoint::token(&params.dir, params.uid, params.exposed)).await?;
    Reply::json(&Token { token })
}

/// The endpoint record to publish once the bind succeeds.
struct Publish {
    dir: String,
    endpoint: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListenParams {
    server: u64,
    #[serde(flatten)]
    binding: Binding,
    home: String,
    incarnation: u64,
    hello_timeout_ms: Option<u64>,
    max_connections: Option<usize>,
    max_in_flight: Option<usize>,
    poll_ms: Option<u64>,
    start_wait_ms: Option<u64>,
    event_capacity: Option<usize>,
    event_poll_ms: Option<u64>,
}

/// A managed app listener obtains its own token and publishes itself. An embedded listener
/// (the protocol parity rig) can bind a private path with its caller-supplied credential.
#[derive(Deserialize)]
#[serde(untagged)]
enum Binding {
    Managed {
        endpoint: launch::Endpoint,
        pid: u32,
        uid: Option<u32>,
    },
    Private {
        path: String,
        token: String,
    },
}

impl Binding {
    fn prepare(self) -> Result<(String, String, Option<Publish>), Fault> {
        match self {
            Self::Private { path, token } => Ok((path, token, None)),
            Self::Managed { endpoint, pid, uid } => {
                let exposed = endpoint::prepare_dir(&endpoint.dir, uid)?;
                if let Some(short) = &endpoint.socket_dir {
                    endpoint::prepare_dir(short, uid)?;
                }
                let token = endpoint::token(&endpoint.dir, uid, exposed)?;
                let record = serde_json::json!({
                    "version": conn::PROTOCOL_VERSION as u32, "socket": endpoint.socket, "pid": pid
                });
                let publish = Publish {
                    dir: endpoint.dir,
                    endpoint: record.to_string(),
                };
                Ok((endpoint.socket, token, Some(publish)))
            }
        }
    }
}

/// An ask as main reads it: the event `control`.
#[derive(Serialize)]
struct AskEvent<'a> {
    server: u64,
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    call: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    caller: Option<&'a Caller>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool: Option<&'a RawValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    args: Option<&'a RawValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<&'a RawValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    query: Option<&'a RawValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    on: Option<bool>,
}

fn ask_event(server: u64, ask: &Ask) -> AskEvent<'_> {
    let mut event = AskEvent {
        server,
        kind: "poll",
        call: None,
        caller: None,
        tool: None,
        args: None,
        name: None,
        query: None,
        on: None,
    };
    match ask {
        Ask::Run {
            call,
            caller,
            tool,
            args,
        } => {
            event.kind = "run";
            event.call = Some(*call);
            event.caller = Some(caller);
            event.tool = Some(tool);
            event.args = args.as_deref();
        }
        Ask::Resolve { call, caller, name } => {
            event.kind = "resolve";
            event.call = Some(*call);
            event.caller = Some(caller);
            event.name = Some(name);
        }
        Ask::Terminals {
            call,
            caller,
            query,
        } => {
            event.kind = "terminals";
            event.call = Some(*call);
            event.caller = Some(caller);
            event.query = Some(query);
        }
        Ask::Lookup { call, caller, name } => {
            event.kind = "lookup";
            event.call = Some(*call);
            event.caller = Some(caller);
            event.name = name.as_deref();
        }
        Ask::Release { caller } => {
            event.kind = "release";
            event.caller = Some(caller);
        }
        Ask::Watch { on } => {
            event.kind = "watch";
            event.on = Some(*on);
        }
        Ask::Poll => {}
    }
    event
}

async fn listen(call: Call) -> Result<Reply, Fault> {
    let params: ListenParams = call.params()?;
    start(call, params, None).await
}

async fn start(
    call: Call,
    params: ListenParams,
    local: Option<&tokio::runtime::Handle>,
) -> Result<Reply, Fault> {
    let managed = match &params.binding {
        Binding::Managed { endpoint, .. } => {
            launch::restore(params.server, endpoint);
            Some(endpoint.dir.clone())
        }
        Binding::Private { .. } => None,
    };
    let server = params.server;
    let result = bind(call, params, local).await;
    if let Some(dir) = managed {
        let failure = result.as_ref().err().map(|fault| fault.message.clone());
        launch::started(server, &failure);
        if !result
            .as_ref()
            .is_err_and(|fault| fault.code == "control_dir_refused")
        {
            let _ = blocking(move || endpoint::record_start(&dir, failure.as_deref())).await;
        }
    }
    result
}

async fn bind(
    call: Call,
    params: ListenParams,
    local: Option<&tokio::runtime::Handle>,
) -> Result<Reply, Fault> {
    let (path, token, publish) = blocking(move || params.binding.prepare()).await?;
    if call.scope.cancelled() {
        return Err(Fault::cancelled());
    }
    let defaults = Tuning::default();
    let tuning = Tuning {
        hello_timeout_ms: params.hello_timeout_ms.unwrap_or(defaults.hello_timeout_ms),
        max_connections: params.max_connections.unwrap_or(defaults.max_connections),
        max_in_flight: params.max_in_flight.unwrap_or(defaults.max_in_flight),
        poll_ms: params.poll_ms.unwrap_or(defaults.poll_ms).max(1),
        start_wait_ms: params.start_wait_ms.unwrap_or(defaults.start_wait_ms),
        event_capacity: params.event_capacity.unwrap_or(defaults.event_capacity),
        event_poll_ms: params
            .event_poll_ms
            .unwrap_or(defaults.event_poll_ms)
            .max(1),
    };
    let events = call.events.clone();
    let server = params.server;
    let (link, queue) = if let Some(runtime) = local {
        let (queue, rx) = desktop::Queue::channel();
        let sender = queue.clone();
        let link = Link::new(tuning, move |ask| desktop::dispatch(sender.clone(), ask));
        runtime.spawn(desktop::Queue::drain(Arc::downgrade(&link), rx));
        (link, Some(queue))
    } else {
        let events = events.clone();
        (
            Link::new(tuning, move |ask| {
                events.send("control", &ask_event(server, &ask))
            }),
            None,
        )
    };
    // The request journal lives beside the endpoint it serves, in the user's own control folder.
    if let Some(publish) = &publish {
        let dir = publish.dir.clone();
        let requests = blocking(move || Ok(requests::Requests::in_dir(&dir))).await?;
        link.keep_requests(requests);
    }
    // Registered before the bind: a connection can ask main something as soon as the listener takes it, and main's
    // push answering it must find this link, or it is dropped with its number and every later push waits for it.
    {
        let mut servers = servers();
        if servers.contains_key(&server) {
            return Err(Fault::new(
                "invalid_params",
                format!("control server {server} already listens"),
            ));
        }
        servers.insert(
            server,
            Server {
                queue,
                link: Arc::clone(&link),
                listening: None,
                path: path.clone(),
                published: None,
                events,
                closed: Arc::new(watch::channel(false).0),
            },
        );
    }
    let serving = conn::Serving {
        link: Arc::clone(&link),
        token: token.into(),
        home: params.home.into(),
        caller_prefix: format!("{:016}", params.incarnation).into(),
        hello_timeout: Duration::from_millis(tuning.hello_timeout_ms),
        max_in_flight: tuning.max_in_flight,
        half_close: cfg!(unix),
    };
    let ours = |entry: &Server| Arc::ptr_eq(&entry.link, &link);
    let current = tokio::runtime::Handle::current();
    let listening = match listen::listen(
        &path,
        serving,
        tuning.max_connections,
        local.unwrap_or(&current),
    )
    .await
    {
        Ok(listening) => listening,
        Err(fault) => {
            let mut servers = servers();
            if servers.get(&server).is_some_and(ours) {
                servers.remove(&server);
            }
            drop(servers);
            link.close();
            return Err(fault);
        }
    };
    let mut published = None;
    if let Some(publish) = publish {
        let dir = publish.dir.clone();
        let written =
            blocking(move || endpoint::write_endpoint(&publish.dir, &publish.endpoint)).await;
        if let Err(fault) = written {
            let entry = {
                let mut servers = servers();
                if servers.get(&server).is_some_and(ours) {
                    servers.remove(&server)
                } else {
                    None
                }
            };
            listening.close().await;
            if let Some(entry) = entry {
                close_server(entry).await;
            }
            return Err(fault);
        }
        published = Some(dir);
    }
    let unclaimed = {
        let mut servers = servers();
        match servers.get_mut(&server).filter(|entry| ours(entry)) {
            Some(entry) if !call.scope.cancelled() => {
                entry.listening = Some(listening);
                entry.published = published;
                None
            }
            _ => {
                if servers.get(&server).is_some_and(ours) {
                    servers.remove(&server);
                }
                Some((listening, published))
            }
        }
    };
    // Closed while it bound (the core's input ended): what it made goes too.
    if let Some((listening, published)) = unclaimed {
        close_server(Server {
            queue: None,
            link,
            listening: Some(listening),
            path,
            published,
            events: call.events.clone(),
            closed: Arc::new(watch::channel(false).0),
        })
        .await;
        return Err(Fault::new(
            "closed",
            format!("control server {server} closed while it started"),
        ));
    }
    Reply::json(&serde_json::Map::new())
}

async fn close_server(server: Server) {
    if let Some(listening) = server.listening {
        listening.close().await;
    }
    server.link.close();
    if let Some(dir) = server.published {
        // Only while it still names this socket: a newer Momo's file is not ours to delete.
        let _ = blocking(move || endpoint::remove_endpoint(&dir, &server.path)).await;
    }
    server.closed.send_replace(true);
}

#[derive(Deserialize)]
struct CloseParams {
    server: u64,
}

async fn close(call: Call) -> Result<Reply, Fault> {
    let params: CloseParams = call.params()?;
    launch::withdraw(params.server);
    let server = servers().remove(&params.server);
    if let Some(server) = server {
        close_server(server).await;
    }
    Reply::json(&serde_json::Map::new())
}

/// Answers once the listener closed (at once when it is not there): the request main keeps open on a listener. An
/// answer says it closed in order, by `control.close` or at the end of the core's input; a core that dies fails the
/// request instead, which is how main learns its socket is gone.
async fn closed(call: Call) -> Result<Reply, Fault> {
    let params: CloseParams = call.params()?;
    let closed = servers()
        .get(&params.server)
        .map(|server| server.closed.subscribe());
    if let Some(mut closed) = closed {
        tokio::select! {
            // A sender that is gone closed too.
            _ = closed.wait_for(|closed| *closed) => {}
            () = call.scope.on_cancel() => return Err(Fault::cancelled()),
        }
    }
    Reply::json(&serde_json::Map::new())
}

/// Closes every listener whose asks go to `events`' output, or to none any more. `serve` calls it when its input
/// ended: main stops the core in its quit teardown before anything could ask for the close, and a main that died
/// never asks. The socket file and `endpoint.json` go with it.
pub async fn close_all(events: &Events) {
    let open: Vec<Server> = {
        let mut servers = servers();
        let numbers: Vec<u64> = servers
            .iter()
            .filter(|(_, server)| !server.events.reaches_another(events))
            .map(|(number, _)| *number)
            .collect();
        numbers
            .into_iter()
            .filter_map(|number| {
                launch::withdraw(number);
                servers.remove(&number)
            })
            .collect()
    };
    for server in open {
        close_server(server).await;
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PushParams {
    server: u64,
    seq: u64,
    kind: String,
    tabs: Option<Vec<TabSnapshot>>,
    call: Option<u64>,
    began: Option<u64>,
    ok: Option<bool>,
    value: Option<Box<RawValue>>,
    message: Option<String>,
    activity: Option<Activity>,
    to: Option<String>,
    text: Option<String>,
}

async fn push(call: Call) -> Result<Reply, Fault> {
    let params: PushParams = call.params()?;
    let invalid = |what: &str| Fault::new("invalid_params", format!("control.push: {what}"));
    let push = match params.kind.as_str() {
        "reply" => Push::Reply {
            call: params
                .call
                .ok_or_else(|| invalid("a reply names its call"))?,
            result: match (params.ok, params.value) {
                (Some(true), Some(value)) => Ok(value),
                _ => Err(params.message.unwrap_or_default()),
            },
            began: params.began,
        },
        "activity" => Push::Activity(
            params
                .activity
                .ok_or_else(|| invalid("an activity is missing"))?,
        ),
        "views" => Push::Views,
        "mail" => Push::Mail {
            to: params
                .to
                .ok_or_else(|| invalid("a report names its caller"))?,
            text: params.text.unwrap_or_default(),
        },
        other => return Err(invalid(&format!("unknown kind {other}"))),
    };
    let link = servers()
        .get(&params.server)
        .map(|server| Arc::clone(&server.link));
    // A push for a listener that closed meanwhile has nobody to tell.
    if let Some(link) = link {
        let views = params
            .tabs
            .map(|tabs| tabs.into_iter().filter_map(TabSnapshot::visible).collect());
        link.push(params.seq, push, views).await?;
    }
    Reply::json(&serde_json::Map::new())
}

#[cfg(test)]
mod ipc_tests {
    use super::*;
    use crate::ipc::Caller;

    fn ctx() -> IpcContext {
        IpcContext {
            caller: Caller {
                key: "w1".into(),
                window: Some(1),
                conn_id: None,
                device_id: None,
                schedule_reservation_id: None,
                native_window: None,
            },
            user_data: None,
        }
    }

    #[tokio::test]
    async fn ipc_start_failure_returns_stored_message_or_null() {
        let _guard = crate::TEST_LOCK.lock().await;
        *START_FAILURE.lock().unwrap() = None;
        assert_eq!(
            ipc_start_failure(ctx(), vec![]).await.unwrap(),
            Some(serde_json::Value::Null)
        );
        *START_FAILURE.lock().unwrap() = Some("permission denied".into());
        assert_eq!(
            ipc_start_failure(ctx(), vec![]).await.unwrap(),
            Some(serde_json::Value::String("permission denied".into()))
        );
        *START_FAILURE.lock().unwrap() = None;
    }
}
