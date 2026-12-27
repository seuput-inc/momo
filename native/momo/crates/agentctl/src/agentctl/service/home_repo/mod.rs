//! The control service owns provenance, ranking and the election. Documents,
//! references, the local journal and every Git operation stay in HomeRepo.
mod curator;
mod documents;
mod evidence;
pub(crate) mod jit;
pub(crate) mod learning;
mod metrics;
mod skills;
mod tools;

use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};

use momo_base::{
    git::{origin, parse::remote_web_base, project::default_git_runner, run::Git},
    run::{Opts, without_selectors},
    server::Scope,
    sha256_hex,
};
use momo_remote::remote::devices::Devices;
use momo_services::home_repo::{Authority, Channel, Error, HomeRepo, Result};
use serde_json::{Value, json};

pub(crate) use super::work::skills::correction_text;
use super::{AgentControl, ControlTab, work::capabilities};
use crate::control::conn::HOME_MCP_PREFIX;
use curator::Curator;

type Window = dyn Fn(i64, bool) -> Option<String> + Send + Sync;

#[derive(Default)]
pub(super) struct State {
    connection: OnceLock<Connection>,
    window: OnceLock<Box<Window>>,
    references: Mutex<VecDeque<tools::Ticket>>,
}

struct Connection {
    home: Arc<HomeRepo>,
    curator: Arc<Curator>,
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
    caller: ControlTab,
    assignment: Option<(String, u64)>,
}

fn assignment(control: &AgentControl, caller: &ControlTab) -> Option<(String, u64)> {
    control
        .items()
        .bound_worker(Some(&caller.tab_id), caller.session_path.as_deref())
        .map(|(id, generation)| (id.to_owned(), generation))
}

fn window(control: &AgentControl, caller: &ControlTab, write: bool) -> Option<String> {
    let state = control.host.state();
    let win = if caller.tab_id.starts_with(HOME_MCP_PREFIX) {
        let win = state.outside_window.as_ref()?.parse::<i64>().ok()?;
        if write || win <= 0 {
            return None;
        }
        win
    } else {
        state.window_of.get(&caller.tab_id)?.parse::<i64>().ok()?
    };
    control.home.window.get()?(win, write)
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
        && !control.host.port().is_closed()
        && !caller.tab_id.starts_with("outside:")
        && caller.host_bot_call.is_none()
        && caller.session_path.as_ref().is_some_and(|s| !s.is_empty())
        && caller.lane_tab.as_ref().is_some_and(|s| !s.is_empty())
        && state.tabs.iter().any(|t| {
            t.tab_id == caller.tab_id
                && t.status.is_up()
                && !t.session_moved
                && !t.setup_pending
                && t.session_generation == caller.session_generation
        })
        && control.turn_scope_of(caller).is_none()
        && !control.worker_revoked(caller)
        && assignment(control, caller) == *worker
        && worker
            .as_ref()
            .is_none_or(|(id, generation)| control.holds_item(caller, id, *generation))
}

impl AgentControl {
    pub fn set_home_window(
        &self,
        check: impl Fn(i64, bool) -> Option<String> + Send + Sync + 'static,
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
        if caller.tab_id.starts_with(HOME_MCP_PREFIX) {
            return Err(Error::Forbidden);
        }
        self.open_home(caller).await
    }

    async fn open_home(&self, caller: &ControlTab) -> Result<HomeAccess> {
        let home = self
            .home
            .connection
            .get()
            .ok_or(Error::NotConnected)?
            .home
            .clone();
        let (binding, epoch, authorized) = home.agent_binding()?;
        let worker = assignment(self, caller);
        if !current(self, caller, &worker) || !Path::new(&caller.cwd).is_absolute() {
            return Err(Error::Forbidden);
        }
        let page = window(self, caller, false).ok_or(Error::Forbidden)?;
        let check = |write| -> Authority {
            let control = Arc::downgrade(&self.0);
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
        let (project, cwd) = project(&caller.cwd, home.owner_device()).await?;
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
            control: self.clone(),
            caller: caller.clone(),
            assignment: worker,
            observed: Default::default(),
        })
    }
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

/// Group host-generated digests so opaque IDs never resemble an unbroken
/// credential or a phone number. Never transform submitted text this way.
fn digest_label(hex: &str) -> String {
    debug_assert!(hex.bytes().all(|c| c.is_ascii_hexdigit()));
    hex.as_bytes()
        .chunks(8)
        .map(|s| std::str::from_utf8(s).expect("hexadecimal digest"))
        .collect::<Vec<_>>()
        .join("_")
}

// A folder name alone must never unite two unrelated projects. Prefer the
// repository identity shared by linked checkouts and machines. A local-only
// directory gets an opaque name scoped to this device, never a published path.
async fn project(cwd: &str, device: &str) -> Result<(String, PathBuf)> {
    let local = tokio::fs::canonicalize(cwd)
        .await
        .map_err(|_| Error::Forbidden)?;
    let mut root = local;
    let mut runner = default_git_runner().await.ok_or(Error::Forbidden)?;
    runner.env = without_selectors(runner.env);
    let git = Git::new(runner, Scope::detached());
    // Most workspaces have a remote. Resolve that identity with a single
    // local config read before falling back to worktree discovery.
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
                timeout_ms: Some(500),
                ..Default::default()
            },
        )
        .await
        .map_err(|_| Error::Forbidden)?;
    if remote.code == 0
        && !remote.truncated
        && let Some(id) = hosted_project(remote.text().trim())
    {
        return Ok((id, PathBuf::from(cwd)));
    }
    if let Some(facts) = origin::read(&git, cwd, 500)
        .await
        .map_err(|_| Error::Forbidden)?
    {
        root = facts
            .project_root(&git, 500)
            .await
            .ok_or(Error::Forbidden)?;
    }
    let digest = sha256_hex(&serde_json::to_vec(&(device, root)).map_err(|_| Error::Forbidden)?);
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
    if id.len() > 220
        || id.split('/').any(|part| {
            part.is_empty()
                || part == "."
                || part == ".."
                || !part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
        })
    {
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
