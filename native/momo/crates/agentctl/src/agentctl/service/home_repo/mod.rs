//! The control service owns provenance, ranking and the election. Documents,
//! references, the local journal and every Git operation stay in HomeRepo.
mod curator;
mod documents;
mod evidence;
mod hosted;
pub(crate) mod jit;
pub(crate) mod learning;
mod metrics;
mod skills;
mod tools;

use std::{
    collections::{HashMap, VecDeque},
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::Instant,
};

use momo_base::{
    git::{
        origin::{self, ProjectFailure},
        parse::remote_web_base,
        project::default_git_runner,
        run::Git,
    },
    run::{Opts, without_selectors},
    server::Scope,
    sha256_hex,
};
use momo_remote::remote::devices::Devices;
use momo_services::home_repo::{AgentDenial, Authority, Channel, Error, HomeRepo, Result};
use serde_json::{Value, json};

pub(crate) use super::work::skills::correction_text;
use super::{AgentControl, ControlTab, host::HostState, work::capabilities};
use crate::{
    agent::{BackendId, ResumeHandle, journal::is_pending_native_id},
    control::conn::HOME_MCP_PREFIX,
};
use curator::Curator;
pub(crate) use evidence::SessionPrivacy;
pub use hosted::HomePeer;
pub(super) use tools::failure;

type Window = dyn Fn(i64, bool) -> Result<String> + Send + Sync;

#[derive(Default)]
pub(super) struct State {
    connection: OnceLock<Connection>,
    window: OnceLock<Box<Window>>,
    peers: Mutex<HashMap<String, HomePeer>>,
    references: Mutex<VecDeque<tools::Ticket>>,
}

struct Connection {
    home: Arc<HomeRepo>,
    curator: Arc<Curator>,
}

/// The trust relationship at the start of a turn, before any Git or index
/// I/O. Even a timed-out search must never learn into a later connection.
#[derive(Clone)]
pub(crate) struct HomeTurn {
    control: AgentControl,
    caller: Arc<ControlTab>,
    named: Option<ResumeHandle>,
    home: Arc<HomeRepo>,
    binding: String,
    epoch: u64,
    authorized: Authority,
    worker: Option<(String, u64)>,
    page: String,
}

#[derive(Clone)]
pub(crate) struct HomeAccess {
    pub(crate) home: Arc<HomeRepo>,
    pub(crate) binding: String,
    pub(crate) project: String,
    pub(crate) cwd: PathBuf,
    pub(crate) access: Authority,
    write: Authority,
    observed: Arc<Mutex<metrics::Observed>>,
    owner: String,
    control: AgentControl,
    caller: Arc<ControlTab>,
    assignment: Option<(String, u64)>,
    shell_scope: Option<String>,
}

fn assignment(control: &AgentControl, caller: &ControlTab) -> Option<(String, u64)> {
    control
        .items()
        .bound_worker(Some(&caller.tab_id), caller.session_path.as_deref())
        .map(|(id, generation)| (id.to_owned(), generation))
}

fn window(control: &AgentControl, caller: &ControlTab, write: bool) -> Option<String> {
    checked_window(control, caller, write, true).ok()
}

fn checked_window(
    control: &AgentControl,
    caller: &ControlTab,
    write: bool,
    explicit: bool,
) -> Result<String> {
    let state = control.host.state();
    let win = window_id(&state, caller, write).ok_or(Error::Forbidden)?;
    match control.home.window.get().ok_or(Error::Forbidden)?(win, write) {
        Err(Error::AgentDenied(AgentDenial::PeerWindow)) if explicit => {
            hosted::pin(control, &state, caller, win)
        }
        result => result,
    }
}

fn window_id(state: &HostState, caller: &ControlTab, write: bool) -> Option<i64> {
    if caller.tab_id.starts_with(HOME_MCP_PREFIX) {
        let win = state.outside_window.as_ref()?.parse::<i64>().ok()?;
        if write || win <= 0 {
            return None;
        }
        Some(win)
    } else {
        state.window_of.get(&caller.tab_id)?.parse().ok()
    }
}

fn current(control: &AgentControl, caller: &ControlTab, worker: &Option<(String, u64)>) -> bool {
    let state = control.host.state();
    if caller.tab_id.starts_with(HOME_MCP_PREFIX) {
        return state.enabled
            && !control.host.port().is_closed()
            && worker.is_none()
            && state
                .outside_callers
                .get(&caller.tab_id)
                .is_some_and(|live| live.cwd == caller.cwd);
    }
    // No ordinary CLI caller, remote view or restricted turn inherits the
    // host's private repository. A caller needs its own live lane.
    capabilities::current(&state, caller)
        && !caller.hidden
        && !control.host.port().is_closed()
        && !caller.tab_id.starts_with("outside:")
        && caller.host_bot_call.is_none()
        && caller.session_path.as_ref().is_some_and(|s| !s.is_empty())
        && caller.lane_tab.as_ref().is_some_and(|s| !s.is_empty())
        && state.tabs.iter().any(|t| {
            t.tab_id == caller.tab_id
                && t.status.is_up()
                && !t.hidden
                && !t.session_moved
                && !t.setup_pending
                && t.session_generation == caller.session_generation
                && t.process_tag == caller.process_tag
        })
        && control.turn_scope_of(caller).is_none()
        && !control.worker_revoked(caller)
        && assignment(control, caller) == *worker
        && worker
            .as_ref()
            .is_none_or(|(id, generation)| control.holds_item(caller, id, *generation))
}

impl AgentControl {
    #[cfg(test)]
    pub(crate) fn set_home_window(
        &self,
        check: impl Fn(i64, bool) -> Option<String> + Send + Sync + 'static,
    ) {
        self.set_home_window_check(move |win, write| check(win, write).ok_or(Error::Forbidden));
    }

    pub fn set_home_window_check(
        &self,
        check: impl Fn(i64, bool) -> Result<String> + Send + Sync + 'static,
    ) {
        let _ = self.home.window.set(Box::new(check));
    }

    /// Installed once by the desktop that owns both services. There is no
    /// agent, page or socket command to install or replace a curator.
    pub fn connect_home_repo(
        &self,
        home: Arc<HomeRepo>,
        devices: Option<Arc<Devices>>,
    ) -> Result<()> {
        let curator = Arc::new(Curator::new(
            Arc::downgrade(&self.0),
            Arc::downgrade(&home),
            devices,
        ));
        home.register_curator(curator.clone())?;
        self.home
            .connection
            .set(Connection { home, curator })
            .map_err(|_| Error::CuratorBusy)
    }

    /// Only the authenticated peer dispatcher calls this. A page cannot
    /// submit a vote by setting an extra property on a manage operation.
    pub async fn home_ballot(
        &self,
        home: &Arc<HomeRepo>,
        peer: String,
        binding: String,
        message: Value,
        access: Authority,
    ) -> Result<Value> {
        let connection = self
            .home
            .connection
            .get()
            .filter(|c| Arc::ptr_eq(&c.home, home))
            .ok_or(Error::Forbidden)?;
        let curator = connection.curator.clone();
        tokio::task::spawn_blocking(move || curator.handle(&peer, &binding, message, &access))
            .await
            .map_err(|_| Error::CuratorBusy)?
    }

    pub(crate) async fn home_access(&self, caller: &ControlTab) -> Result<HomeAccess> {
        self.home_turn(caller)?.open().await
    }

    pub(crate) fn home_turn(&self, caller: &ControlTab) -> Result<HomeTurn> {
        if caller.tab_id.starts_with(HOME_MCP_PREFIX) {
            return Err(Error::Forbidden);
        }
        self.pin_home(caller, false)
    }

    async fn open_home(&self, caller: &ControlTab, external_read: bool) -> Result<HomeAccess> {
        if !external_read && caller.tab_id.starts_with(HOME_MCP_PREFIX) {
            return Err(Error::Forbidden);
        }
        self.pin_home(caller, true)?.open().await
    }

    fn pin_home(&self, caller: &ControlTab, explicit: bool) -> Result<HomeTurn> {
        // Pin before checking the caller as before, but never disclose the
        // binding state to a hidden session or an ungranted window.
        let grant = self
            .home
            .connection
            .get()
            .ok_or(Error::NotConnected)
            .and_then(|c| {
                let grant = if explicit {
                    c.home.tool_binding()
                } else {
                    c.home.agent_binding()
                };
                grant.map(|grant| (c.home.clone(), grant))
            });
        if !explicit && let Err(error) = grant {
            return Err(error);
        }
        let worker = assignment(self, caller);
        if !current(self, caller, &worker) {
            return Err(Error::Forbidden);
        }
        let page = checked_window(self, caller, false, explicit)?;
        check_cwd(&caller.cwd).map_err(deny_project)?;
        let (home, (binding, epoch, authorized)) = grant?;
        Ok(HomeTurn {
            control: self.clone(),
            caller: Arc::new(caller.clone()),
            named: None,
            home,
            binding,
            epoch,
            authorized,
            worker,
            page,
        })
    }
}

impl HomeTurn {
    /// Pin even a named session in the same process and folder. Only an
    /// accepted first-turn promotion may transfer outstanding observations.
    pub(in crate::agentctl::service) fn shell_scope(&self) -> Option<String> {
        let tab = &self.caller;
        let tag = tab.process_tag.as_deref().filter(|tag| !tag.is_empty())?;
        let session = self
            .named
            .as_ref()
            .map(|h| &h.native_id)
            .or(tab.session_path.as_ref())?;
        let handle = self.named.as_ref().or(tab.native_handle.as_ref());
        let fingerprint = sha256_hex(
            &serde_json::to_vec(&(
                &self.binding,
                self.epoch,
                &self.page,
                &self.worker,
                tag,
                &tab.tab_id,
                &tab.lane_tab,
                &tab.cwd,
                tab.backend,
                tab.session_generation,
                session,
                handle.and_then(|h| h.account_id()),
            ))
            .ok()?,
        );
        Some(digest_label(&fingerprint[..32]))
    }

    pub(crate) fn count(&self, event: momo_services::home_repo::PipelineEvent) {
        if (self.authorized)() {
            self.home.record_pipeline(&self.binding, event);
        }
    }

    pub(crate) fn outcome(&self, event: momo_services::home_repo::LearningOutcome) {
        if (self.authorized)() {
            self.home.record_learning(&self.binding, event);
        }
    }

    /// After a failed handoff only an anonymous completion count survives.
    /// Drop the caller, its grants and any outstanding lookup or evidence.
    pub(crate) fn into_completion_counter(self) -> impl FnOnce() + Send + Sync + 'static {
        let Self {
            authorized,
            home,
            binding,
            ..
        } = self;
        move || {
            if authorized() {
                home.record_pipeline(
                    &binding,
                    momo_services::home_repo::PipelineEvent::CompletedTurn,
                );
                home.record_learning(
                    &binding,
                    momo_services::home_repo::LearningOutcome::NotSubmitted,
                );
            }
        }
    }

    pub(crate) fn cwd(&self) -> &Path {
        Path::new(&self.caller.cwd)
    }

    /// Record the one identity change that keeps the pool generation.
    /// The original capability stays pinned until the host confirms it.
    pub(crate) fn promote(&mut self, old: &ResumeHandle, next: &ResumeHandle) -> bool {
        if self.caller.session_generation.is_none() {
            self.count(momo_services::home_repo::PipelineEvent::MissingSessionGeneration);
            return false;
        }
        if self.named.is_some()
            || !matches!(old.backend, BackendId::ProviderCli(_))
            || self.caller.backend != Some(old.backend)
            || !self.matches_session(&old.native_id)
            || !matches_handle(&self.caller, old)
            || next.backend != old.backend
            || next.account_id() != old.account_id()
            || !is_pending_native_id(&old.native_id)
            || is_pending_native_id(&next.native_id)
            || next.native_id.trim().is_empty()
            || next.native_id.contains(['/', '\\', ':'])
        {
            return false;
        }
        self.named = Some(next.clone());
        true
    }

    pub(crate) fn matches_session(&self, session: &str) -> bool {
        self.caller.session_path.as_deref() == Some(session)
    }

    pub(crate) async fn open(self) -> Result<HomeAccess> {
        if !(self.authorized)() {
            return Err(Error::Forbidden);
        }
        let (project, cwd) = project(&self.caller.cwd, self.home.owner_device())
            .await
            .map_err(deny_project)?;
        self.grant(project, cwd, Default::default())
    }

    // None only while the original tab is still waiting for the pool's
    // provisional ID to change. Any other transition fails closed.
    fn named_tab<'a>(&self, state: &'a HostState) -> Option<Option<&'a ControlTab>> {
        let original = &self.caller;
        let Some(live) = state.tabs.iter().find(|tab| tab.tab_id == original.tab_id) else {
            return Some(None);
        };
        if !state.enabled
            || original.hidden
            || live.hidden
            || live.backend != original.backend
            || live.session_generation != original.session_generation
            || live.lane_tab != original.lane_tab
            || live.process_tag != original.process_tag
            || live.cwd != original.cwd
            || live.viewing
            || live.device.is_some()
            || live.session_moved
        {
            return Some(None);
        }
        if live.session_path == original.session_path {
            return None;
        }
        Some(
            self.named
                .as_ref()
                .is_some_and(|handle| {
                    live.session_path.as_deref() == Some(&handle.native_id)
                        && matches_handle(live, handle)
                })
                .then_some(live),
        )
    }

    /// ACP can request an excerpt after naming the session. Recheck the
    /// exact same authority without extending the lifetime of any old ticket.
    pub(crate) fn named_revision(&self) -> Option<u64> {
        let state = self.control.host.state();
        let live = self.named_tab(&state)??;
        if !(self.authorized)()
            || !current(&self.control, live, &self.worker)
            || window(&self.control, live, false).as_ref() != Some(&self.page)
        {
            return None;
        }
        self.home.agent_revision(&self.binding)
    }

    /// The pool publishes a provider's first real ID after the lane accepts
    /// it. Only the background completion task may wait for that transition.
    pub(crate) async fn finish(mut self, prepared: Option<HomeAccess>) -> Result<HomeAccess> {
        if self.named.is_none() {
            return match prepared {
                Some(ctx) if (ctx.access)() => Ok(ctx),
                Some(_) => Err(Error::Forbidden),
                None => self.open().await,
            };
        }
        self.caller = self
            .control
            .host
            .wait_for(Some(self.control.tuning.state_timeout_ms), |state| {
                self.named_tab(state)
                    .map(|live| live.cloned().map(Arc::new))
            })
            .await
            .flatten()
            .ok_or(Error::Forbidden)?;
        match prepared {
            Some(ctx) => self.grant(ctx.project, ctx.cwd, ctx.observed),
            None => self.open().await,
        }
    }

    fn grant(
        self,
        project: String,
        cwd: PathBuf,
        observed: Arc<Mutex<metrics::Observed>>,
    ) -> Result<HomeAccess> {
        let shell_scope = self.shell_scope();
        let Self {
            control,
            caller,
            worker,
            page,
            home,
            binding,
            epoch,
            authorized,
            ..
        } = self;
        let check = |write| -> Authority {
            let control = Arc::downgrade(&control.0);
            let pinned = caller.clone();
            let job = worker.clone();
            let pin = page.clone();
            let authorized = authorized.clone();
            Arc::new(move || {
                authorized()
                    && control.upgrade().is_some_and(|inner| {
                        let control = AgentControl(inner);
                        current(&control, &pinned, &job)
                            && window(&control, &pinned, write).as_ref() == Some(&pin)
                    })
            })
        };
        let access = check(false);
        let write = check(true);
        if !access() {
            return Err(Error::Forbidden);
        }
        let owner = sha256_hex(
            &serde_json::to_vec(&(
                &binding,
                epoch,
                &project,
                &page,
                &caller.tab_id,
                &caller.lane_tab,
                &caller.session_path,
                caller.session_generation,
                &worker,
            ))
            .map_err(|_| Error::Forbidden)?,
        );
        Ok(HomeAccess {
            home,
            binding,
            project,
            cwd,
            access,
            write,
            owner,
            control,
            caller,
            assignment: worker,
            shell_scope,
            observed,
        })
    }
}

fn matches_handle(tab: &ControlTab, handle: &ResumeHandle) -> bool {
    // During the pool's path change the public handle can still be absent.
    tab.native_handle.as_ref().is_none_or(|live| {
        live.native_id == handle.native_id
            && live.backend == handle.backend
            && live.account_id() == handle.account_id()
    })
}

impl HomeAccess {
    pub(crate) fn revision(&self) -> Option<u64> {
        (self.access)()
            .then(|| self.home.agent_revision(&self.binding))
            .flatten()
    }

    pub(crate) async fn read(&self, mut request: Value) -> Result<Value> {
        if !(self.access)() {
            return Err(Error::Forbidden);
        }
        request["binding"] = json!(self.binding);
        let result = self
            .home
            .request(Channel::Read, request, self.access.clone(), None)
            .await?;
        if !(self.access)() {
            return Err(Error::Forbidden);
        }
        Ok(result)
    }

    pub(crate) async fn metadata(&self, path: &str, blob: Option<&str>) -> Result<Value> {
        // The owner's table of contents contains titles from every project.
        // Keep it available for navigation in Home, but never issue a
        // project agent a snippet, section or backlink into that document.
        if path.eq_ignore_ascii_case(documents::INDEX) {
            return Err(Error::Forbidden);
        }
        let tree = self
            .read(json!({"op":"tree", "prefix":path, "limit":1}))
            .await?;
        let node = &tree["documents"][0];
        if node["path"] != path
            || blob.is_some_and(|b| node["blob"] != b)
            || !eligible(node, &self.project)
        {
            return Err(Error::Forbidden);
        }
        Ok(node.clone())
    }
}

fn eligible(node: &Value, project: &str) -> bool {
    if node["status"] != "active" || !node["indexError"].is_null() {
        return false;
    }
    let Some(scopes) = node["appliesTo"].as_array() else {
        return false;
    };
    let mut projects = scopes
        .iter()
        .filter_map(Value::as_str)
        .filter(|s| {
            s.get(..8)
                .is_some_and(|t| t.eq_ignore_ascii_case("project/"))
        })
        .peekable();
    projects.peek().is_none() || projects.any(|s| s.strip_prefix("project/") == Some(project))
}

// A native item ID is six random bytes. Decimal runs in its hex spelling can
// resemble phone numbers in a local attestation. Keep the exact identity for
// lookups, and keep reading older string proofs without guessing separators.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(from = "StoredItem", into = "StoredItem")]
pub(super) struct ProofItem(pub(super) String);

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(untagged)]
enum StoredItem {
    Legacy(String),
    Native([u8; 6]),
}

impl From<StoredItem> for ProofItem {
    fn from(item: StoredItem) -> Self {
        Self(match item {
            StoredItem::Legacy(id) => id,
            StoredItem::Native(bytes) => format!("item-{}", momo_base::hex(&bytes)),
        })
    }
}

impl From<ProofItem> for StoredItem {
    fn from(ProofItem(id): ProofItem) -> Self {
        if let Some(hex) = id.strip_prefix("item-")
            && hex.len() == 12
            && hex
                .bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
            && hex
                .as_bytes()
                .windows(9)
                .any(|w| w.iter().all(u8::is_ascii_digit))
        {
            return Self::Native(std::array::from_fn(|i| {
                u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).expect("hex item ID")
            }));
        }
        Self::Legacy(id)
    }
}

/// Group host-generated digests so opaque IDs never resemble an unbroken
/// credential or a phone number. Never transform submitted text this way.
pub(in crate::agentctl::service) fn digest_label(hex: &str) -> String {
    debug_assert!(hex.bytes().all(|c| c.is_ascii_hexdigit()));
    hex.as_bytes()
        .chunks(8)
        .map(|s| std::str::from_utf8(s).expect("hexadecimal digest"))
        .collect::<Vec<_>>()
        .join("_")
}

fn deny_project(failure: ProjectFailure) -> Error {
    report_project_failure(failure, std::io::stderr().lock())
}

fn report_project_failure(failure: ProjectFailure, mut log: impl Write) -> Error {
    // The desktop collects core stderr. A failed log write must not change the denial.
    let _ = writeln!(log, "[home-project] {failure}");
    AgentDenial::Project.into()
}

fn check_cwd(cwd: &str) -> std::result::Result<(), ProjectFailure> {
    let started = Instant::now();
    if !Path::new(cwd).is_absolute() {
        return Err(ProjectFailure::new("cwd", "not_absolute", started));
    }
    Ok(())
}

// Git walks up from the physical cwd. Any .git (including a worktree
// pointer), bare HEAD or uncertain metadata needs Git's own discovery.
// Recheck on each lookup so creating/replacing a checkout takes effect
// immediately. Never interpret a failed Git invocation as a local project.
async fn outside_checkout(cwd: &str, local: &Path) -> bool {
    let cwd = PathBuf::from(cwd);
    let physical = local.to_owned();
    tokio::task::spawn_blocking(move || {
        let clear = |path: &Path| {
            path.ancestors().all(|dir| {
                [".git", "HEAD"].iter().all(|name| {
                    matches!(std::fs::symlink_metadata(dir.join(name)),
                        Err(e) if e.kind() == ErrorKind::NotFound)
                })
            })
        };
        physical.is_dir()
            && clear(&physical)
            && (cwd == physical || clear(&cwd))
            && std::fs::canonicalize(&cwd).is_ok_and(|after| after == physical)
    })
    .await
    .unwrap_or(false)
}

// A folder name alone must never unite two unrelated projects. Prefer the
// repository identity shared by linked checkouts and machines. A local-only
// directory gets an opaque name scoped to this device, never a published path.
async fn project(
    cwd: &str,
    device: &str,
) -> std::result::Result<(String, PathBuf), ProjectFailure> {
    let started = Instant::now();
    let local = tokio::fs::canonicalize(cwd).await.map_err(|error| {
        let kind = match error.kind() {
            ErrorKind::NotFound => "not_found",
            ErrorKind::PermissionDenied => "permission_denied",
            ErrorKind::NotADirectory => "not_directory",
            ErrorKind::InvalidInput => "invalid_input",
            ErrorKind::TimedOut => "timeout",
            _ => "path_error",
        };
        ProjectFailure::new("canonicalize", kind, started)
    })?;
    let started = Instant::now();
    let mut runner = default_git_runner()
        .await
        .ok_or_else(|| ProjectFailure::new("git_lookup", "unavailable", started))?;
    if outside_checkout(cwd, &local).await {
        return local_project(cwd, device, local);
    }
    runner.env = without_selectors(runner.env);
    // Windows starts Git suspended and assigns its job before resuming.
    // Bound the remaining probes even on slow launches.
    let timeout_ms = if cfg!(windows) { 3_000 } else { 500 };
    let git = Git::new(runner, Scope::detached());
    // Most workspaces have a remote. Resolve that identity with a single
    // local config read before falling back to worktree discovery.
    let started = Instant::now();
    let remote = git
        .run(
            cwd,
            &[
                "config",
                "--local",
                "--no-includes",
                "--get",
                "remote.origin.url",
            ],
            Opts {
                timeout_ms: Some(timeout_ms),
                ..Default::default()
            },
        )
        .await
        .map_err(|fault| {
            ProjectFailure::git("git_config", &fault, started).with_times(git.first_timeout())
        })?;
    if remote.code == 0
        && !remote.truncated
        && let Some(id) = hosted_project(remote.text().trim())
    {
        return Ok((id, PathBuf::from(cwd)));
    }
    let started = Instant::now();
    let root = if let Some(facts) = origin::read(&git, cwd, timeout_ms)
        .await
        .map_err(|fault| ProjectFailure::git("git_discovery", &fault, started))?
    {
        facts.try_project_root(&git, timeout_ms).await?
    } else {
        local
    };
    local_project(cwd, device, root)
}

fn local_project(
    cwd: &str,
    device: &str,
    root: PathBuf,
) -> std::result::Result<(String, PathBuf), ProjectFailure> {
    let started = Instant::now();
    let key = serde_json::to_vec(&(device, root))
        .map_err(|_| ProjectFailure::new("project_key", "encode_failed", started))?;
    let digest = sha256_hex(&key);
    Ok((
        format!("local-{}", digest_label(&digest[..32])),
        PathBuf::from(cwd),
    ))
}

fn hosted_project(url: &str) -> Option<String> {
    // The web display helper omits custom ports. Don't accidentally share
    // knowledge between two servers on one host, or a URL with a query
    // selecting a different repository. Use the local identity in that case.
    if url.contains(['?', '#', '\\'])
        || url.contains("://") && url::Url::parse(url).ok()?.port().is_some()
    {
        return None;
    }
    let base = remote_web_base(url.trim_end_matches('/'))?;
    let (host, path) = base.strip_prefix("https://")?.split_once('/')?;
    let id = format!("{}/{path}", host.to_ascii_lowercase());
    if !momo_services::home_repo::curator::valid_project_id(&id) {
        return None;
    }
    Some(if id.starts_with("github.com/") {
        id.to_ascii_lowercase()
    } else {
        id
    })
}

#[cfg(test)]
pub(crate) mod tests;
