//! The core owns the dashboard listener, child and retry budget. The installed stock modules run only in Bun.
mod benchmark;
pub(crate) mod bot;
pub(crate) use benchmark::weight as benchmark_weight;
mod front;
pub(crate) mod ipc;
mod machine_state;
mod model_setup;
mod page;
mod paired_runs;
mod runners;
pub(crate) use runners::window_closed;

use std::collections::HashMap;
use std::io;
use std::net::Ipv4Addr;
use std::process::Stdio;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::process::{ChildStdin, ChildStdout, Command};
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crate::restart::RestartBudget;
use crate::server::{Call, Events, Fault, Registry, Reply, at_once};
use crate::sidecar::{MAX_RESTART_ATTEMPTS, strip_vt_control_characters};

/// The host's command. `env` is its whole environment, or with `omp` named only main's own variables (what it set
/// since the core started, the package root): the core lays them over its spawn environment with that omp's folders on
/// `PATH` at every start (`momo_base::run::omp_run_env`).
#[derive(Clone, Deserialize)]
struct Launch {
    id: u64,
    command: String,
    args: Vec<String>,
    env: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    omp: Option<String>,
}

struct Endpoint {
    local: front::Target,
    listener: TcpListener,
    queries: mpsc::Sender<page::Query>,
}

/// How long a read past its deadline gives the server to answer its status before it counts as hung.
const STATUS_PROBE: Duration = Duration::from_secs(2);

impl Endpoint {
    fn new(listener: TcpListener, queries: mpsc::Sender<page::Query>) -> io::Result<Self> {
        let local = front::Target {
            port: listener.local_addr()?.port(),
            bearer: front::bearer()?,
        };
        Ok(Self {
            local,
            listener,
            queries,
        })
    }

    /// `None`: the read passed its deadline and the server did not answer even its status (Orca's dead scan
    /// worker, 25 Nov 2026): its loop is stuck, so the caller replaces it. A server that still answers its status
    /// was only slow, and the read fails as before.
    async fn fetch(
        &self,
        p: front::Fetch,
    ) -> Result<Option<Box<serde_json::value::RawValue>>, Fault> {
        let read = async {
            match front::fetch(&self.local, p).await {
                Err(fault) if fault.code == front::TIMED_OUT => {
                    if front::answers(&self.local, STATUS_PROBE).await {
                        Err(Fault::new("stats_api_error", fault.message))
                    } else {
                        Ok(None)
                    }
                }
                result => result.map(Some),
            }
        };
        // Pin the port against reuse, but don't wait on its backlog after the serving task ends.
        tokio::select! {
            result = read => result,
            _ = self.queries.closed() => Err(Fault::new("stats_api_error", "Stats server is not answering")),
        }
    }
}

#[derive(Default)]
enum Phase {
    #[default]
    Pending,
    Ready(Arc<Endpoint>),
    Idle,
}

#[derive(Default)]
struct State {
    phase: Phase,
    budget: RestartBudget,
}

impl State {
    fn revive(&mut self, now: Instant) -> &'static str {
        if !matches!(self.phase, Phase::Idle) {
            return "already-pending";
        }
        let verdict = self.budget.revive(now);
        if verdict == "scheduled" {
            self.phase = Phase::Pending;
        }
        verdict
    }

    fn exited(&mut self, clean: bool) -> Option<Duration> {
        let delay = if clean {
            None
        } else {
            self.budget.next_delay()
        };
        self.phase = if delay.is_some() {
            Phase::Pending
        } else {
            Phase::Idle
        };
        delay
    }
}

#[derive(Default)]
struct Host {
    state: Mutex<State>,
    demand: Notify,
    ready: Notify,
    /// A read found the running server hung (`Endpoint::fetch`): `child` kills it and the restart ladder runs.
    hung: Notify,
}

struct Running {
    host: Arc<Host>,
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
    events: Events,
}

#[derive(Deserialize)]
struct PageConfig {
    launch: Option<Launch>,
    stopped: bool,
}

#[derive(Default)]
struct Hosts {
    running: HashMap<u64, Running>,
    page: Option<(Events, PageConfig)>,
}

static HOSTS: LazyLock<Mutex<Hosts>> = LazyLock::new(Mutex::default);

fn ready_port(line: &str) -> Option<u16> {
    let line = strip_vt_control_characters(line);
    let address = line.trim().strip_prefix("momo-stats-ready http://")?;
    let port = address
        .strip_prefix("127.0.0.1:")
        .or_else(|| address.strip_prefix("localhost:"))?
        .trim_end_matches('/');
    if !port.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    port.parse::<u16>().ok().filter(|p| *p != 0)
}

async fn line(
    reader: &mut BufReader<ChildStdout>,
    buf: &mut Vec<u8>,
    max: usize,
) -> io::Result<bool> {
    let mut bounded = reader.take((max - buf.len()) as u64);
    let n = bounded.read_until(b'\n', buf).await?;
    if bounded.limit() == 0 && !buf.ends_with(b"\n") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "stats worker frame too large",
        ));
    }
    Ok(n != 0)
}

// One ordered exchange at a time over the worker's private pipes. A dropped HTTP reader never consumes the next reader's reply.
async fn database(
    mut input: ChildStdin,
    mut output: BufReader<ChildStdout>,
    mut queries: mpsc::Receiver<page::Query>,
) -> io::Result<()> {
    let mut pending: Option<oneshot::Sender<Vec<u8>>> = None;
    let mut buf = Vec::new();
    loop {
        tokio::select! {
            read = line(&mut output, &mut buf, crate::http::BODY_MAX) => {
                if !read? { return Ok(()); }
                if buf.starts_with(page::RECORDS) && let Some(reply) = pending.take() {
                    let _ = reply.send(std::mem::take(&mut buf));
                }
                buf.clear();
            }
            query = queries.recv(), if pending.is_none() => {
                let Some(mut query) = query else { return Ok(()); };
                if query.reply.is_closed() { continue; }
                query.line.push('\n');
                input.write_all(query.line.as_bytes()).await?;
                pending = Some(query.reply);
            }
        }
    }
}

async fn serving(host: &Host, mut input: ChildStdin, output: ChildStdout) -> io::Result<()> {
    // Each worker gets its own credential via the private pipe, never argv, environment or logs.
    let bearer = front::bearer()?;
    input.write_all(bearer.as_bytes()).await?;
    input.write_all(b"\n").await?;
    let mut output = BufReader::new(output);
    let mut buf = Vec::new();
    let upstream = loop {
        if !line(&mut output, &mut buf, 4096).await? {
            return Ok(());
        }
        if let Some(port) = ready_port(&String::from_utf8_lossy(&buf)) {
            break front::Target { port, bearer };
        }
        buf.clear();
    };
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    eprintln!("[stats-server] ready on http://{}", listener.local_addr()?);
    let (queries, rx) = mpsc::channel(16);
    let endpoint = Arc::new(Endpoint::new(listener, queries)?);
    {
        let mut state = host.state.lock().unwrap();
        state.budget.note_ready();
        state.phase = Phase::Ready(endpoint.clone());
    }
    host.ready.notify_waiters();
    tokio::select! {
        result = front::serve(&endpoint, upstream) => result,
        result = database(input, output, rx) => result,
    }
}

async fn child(launch: &Launch, host: &Host, stop: &mut watch::Receiver<bool>) -> io::Result<bool> {
    let mut cmd = Command::new(&launch.command);
    let env = match &launch.omp {
        Some(bin) => std::borrow::Cow::Owned(crate::run::omp_run_env(bin, &launch.env).await),
        None => std::borrow::Cow::Borrowed(&launch.env),
    };
    cmd.args(&launch.args).env_clear();
    crate::run::Runner::apply_environment(&env, &mut cmd);
    cmd.env("PI_NOTIFICATIONS", "off")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true);
    let mut child = crate::sys::spawn_background(&mut cmd)?;
    let input = child.stdin.take().expect("piped stdin");
    let output = child.stdout.take().expect("piped stdout");
    let hung = tokio::select! {
        biased;
        _ = stop.changed() => false,
        _ = host.hung.notified() => true,
        status = child.wait() => return status.map(|s| s.success()),
        result = serving(host, input, output) => {
            if let Err(e) = result { eprintln!("[stats-server] {e}"); }
            // EOF can precede wait() on a clean exit. Let the process report its actual status.
            false
        }
    };
    // Dropping serving closed stdin, including when the worker never finished its imports or bound a port.
    host.state.lock().unwrap().phase = Phase::Pending;
    // A hung worker's blocked loop never reads its stdin's end: it is killed at once, and counts as a crash.
    if !hung && let Ok(status) = tokio::time::timeout(Duration::from_secs(5), child.wait()).await {
        return status.map(|s| s.success());
    }
    child.kill().await?;
    Ok(false)
}

async fn supervise(launch: Launch, host: Arc<Host>, mut stop: watch::Receiver<bool>) {
    while !*stop.borrow() {
        let clean = match child(&launch, &host, &mut stop).await {
            Ok(clean) => clean,
            Err(e) => {
                eprintln!("[stats-server] {e}");
                false
            }
        };
        if *stop.borrow() {
            break;
        }
        let delay = host.state.lock().unwrap().exited(clean);
        if !clean {
            match delay {
                Some(d) => eprintln!("[stats-server] restart in {}ms", d.as_millis()),
                None => eprintln!("[stats-server] failed after {MAX_RESTART_ATTEMPTS} attempts"),
            }
        }
        tokio::select! {
            _ = stop.changed() => break,
            _ = async { match delay { Some(delay) => tokio::time::sleep(delay).await, None => host.demand.notified().await } } => {}
        }
    }
}

fn spawn(launch: Launch, events: Events) -> Running {
    let host = Arc::new(Host::default());
    let (stop, rx) = watch::channel(false);
    let task = tokio::spawn(supervise(launch, host.clone(), rx));
    Running {
        host,
        stop,
        task,
        events,
    }
}

fn start(call: Call) -> Result<Reply, Fault> {
    let launch: Launch = call.params()?;
    HOSTS
        .lock()
        .unwrap()
        .running
        .entry(launch.id)
        .or_insert_with(|| spawn(launch, call.events));
    Reply::json(&())
}

enum Read {
    Ready(Box<serde_json::value::RawValue>),
    Down { exhausted: bool },
}

enum PageHost {
    Manager(u64, Arc<Host>),
    Down(bool),
}

impl Hosts {
    /// The exact manager main selected. After core replacement the launch facts are replayed, but
    /// the worker opens lazily on the first read. Never borrow a manager from another connection.
    fn page_host(&mut self) -> Result<PageHost, Fault> {
        let Some((events, config)) = &self.page else {
            return Ok(PageHost::Down(false));
        };
        let Some(launch) = &config.launch else {
            return Ok(PageHost::Down(config.stopped));
        };
        let running = self
            .running
            .entry(launch.id)
            .or_insert_with(|| spawn(launch.clone(), events.clone()));
        if !running.events.same_output(events) {
            return Err(Fault::new(
                "stats_api_error",
                "Stats manager belongs to another connection",
            ));
        }
        Ok(PageHost::Manager(launch.id, running.host.clone()))
    }

    fn stop(&mut self, id: u64) -> Option<Running> {
        if let Some((_, config)) = &mut self.page
            && config.launch.as_ref().is_some_and(|launch| launch.id == id)
        {
            config.launch = None;
            config.stopped = true;
        }
        self.running.remove(&id)
    }
}

async fn read(
    host: Arc<Host>,
    p: front::Fetch,
    scope: &crate::server::Scope,
) -> Result<Read, Fault> {
    let endpoint = {
        let mut state = host.state.lock().unwrap();
        if let Phase::Ready(endpoint) = &state.phase {
            endpoint.clone()
        } else {
            let revive = state.revive(Instant::now());
            if revive == "scheduled" {
                host.demand.notify_one();
            }
            return Ok(Read::Down {
                exhausted: revive == "exhausted",
            });
        }
    };
    let data = tokio::select! {
        result = endpoint.fetch(p) => result?,
        _ = scope.on_cancel() => return Err(Fault::cancelled()),
    };
    if let Some(data) = data {
        return Ok(Read::Ready(data));
    }
    // Hung: restart only the endpoint that timed out. The reader keeps its last figures.
    let current = matches!(&host.state.lock().unwrap().phase, Phase::Ready(ready) if Arc::ptr_eq(ready, &endpoint));
    if current {
        eprintln!("[stats-server] not answering: restarting");
        host.hung.notify_one();
    }
    Ok(Read::Down { exhausted: false })
}

async fn fetch(call: Call) -> Result<Reply, Fault> {
    let p: front::Fetch = call.params()?;
    let host = HOSTS
        .lock()
        .unwrap()
        .running
        .get(&p.id)
        .map(|h| h.host.clone());
    let result = match host {
        Some(host) => read(host, p, &call.scope).await?,
        None => Read::Down { exhausted: true },
    };
    match result {
        Read::Down { exhausted } => Reply::json(&json!({"ready":false,"exhausted":exhausted})),
        Read::Ready(data) => {
            #[derive(serde::Serialize)]
            struct Available {
                ready: bool,
                data: Box<serde_json::value::RawValue>,
            }
            Reply::json(&Available { ready: true, data })
        }
    }
}

pub(super) async fn close_all(events: &Events) {
    let tasks: Vec<_> = {
        let mut hosts = HOSTS.lock().unwrap();
        if hosts
            .page
            .as_ref()
            .is_some_and(|(owner, _)| !owner.reaches_another(events))
        {
            hosts.page = None;
        }
        hosts
            .running
            .extract_if(|_, running| !running.events.reaches_another(events))
            .map(|(_, running)| {
                running.stop.send_replace(true);
                running.task
            })
            .collect()
    };
    for task in tasks {
        let _ = task.await;
    }
}

#[derive(Deserialize)]
struct Id {
    id: u64,
}

fn configure_page(call: Call) -> Result<Reply, Fault> {
    let config = call.params()?;
    HOSTS.lock().unwrap().page = Some((call.events, config));
    Reply::json(&())
}

pub(super) fn register(registry: &mut Registry) {
    runners::register(registry);
    machine_state::register(registry);
    registry.add("stats.configurePage", |call| at_once(configure_page(call)));
    registry.add("stats.start", |c| at_once(start(c)));
    registry.add("stats.fetch", |c| Box::pin(fetch(c)));
    registry.add("stats.stop", |c| {
        let running = c.params::<Id>().map(|p| HOSTS.lock().unwrap().stop(p.id));
        if let Ok(Some(host)) = &running {
            host.stop.send_replace(true);
        }
        Box::pin(async move {
            if let Some(host) = running? {
                host.task
                    .await
                    .map_err(|e| Fault::new("stats_stop", e.to_string()))?;
            }
            Reply::json(&())
        })
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readiness_accepts_only_the_workers_loopback_announcement() {
        assert_eq!(
            ready_port("\x1b[32mmomo-stats-ready http://127.0.0.1:54321\x1b[39m"),
            Some(54321)
        );
        for line in [
            "http://localhost:9",
            "momo-stats-ready http://example.com:9",
            "momo-stats-ready http://127.0.0.1:0",
            "momo-stats-ready http://localhost",
        ] {
            assert_eq!(ready_port(line), None);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_read_pinning_the_old_listener_ends_when_its_worker_exits() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let (queries, worker) = mpsc::channel(1);
        let endpoint = Endpoint::new(listener, queries).unwrap();
        let p = serde_json::from_value(json!({"id": 1, "path": "/api/status"})).unwrap();
        let read = endpoint.fetch(p);
        tokio::pin!(read);
        tokio::select! {
            biased;
            result = &mut read => panic!("read finished before accept: {result:?}"),
            _ = std::future::ready(()) => {}
        }
        drop(worker);
        assert_eq!(
            read.await.unwrap_err(),
            Fault::new("stats_api_error", "Stats server is not answering")
        );
    }

    #[test]
    fn a_clean_exit_waits_for_demand_and_concurrent_readers_revive_only_once() {
        let mut state = State::default();
        let now = Instant::now();
        assert_eq!(state.exited(true), None);
        assert_eq!(state.revive(now), "scheduled");
        assert_eq!(state.revive(now), "already-pending");
        assert_eq!(state.exited(false), Some(Duration::from_secs(1)));
        assert_eq!(state.revive(now), "already-pending");
    }
}
