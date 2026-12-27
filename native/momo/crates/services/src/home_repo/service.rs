use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use momo_base::gh::repositories::{self, Identity, Repository};
use momo_base::relock::Relock;
use momo_base::server::{Fault, Scope};
use momo_remote::remote::devices::HomeRepoGrant;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::runtime::Handle;
use tokio::sync::Notify;

use super::curator::{CuratorPort, Engine, Submission, Unregistered};
use super::repository::{Binding, SyncState};
use super::sync::Sync as SyncJob;
use super::{Error, Result, storage};

pub(super) type Access<'a> = dyn Fn() -> bool + Send + Sync + 'a;
pub type Authority = Arc<dyn Fn() -> bool + Send + Sync>;
pub type Changes = Arc<dyn Fn(Value) + Send + Sync>;

pub(super) trait Provider: Send + Sync {
    fn identity(
        &self,
        name: &str,
        create: bool,
        background: bool,
        scope: Scope,
    ) -> Result<Identity>;
    fn list(&self, page: u32, scope: Scope) -> Result<(Vec<Repository>, bool)>;
    fn url(&self, identity: &Identity) -> String {
        format!("https://github.com/{}.git", identity.repo.repository)
    }
}

struct GitHub;

fn github_error(fault: Fault) -> Error {
    let message = fault.message.to_ascii_lowercase();
    match fault.code.as_ref() {
        "gh_missing" | "gh_unauthenticated" => Error::AuthRequired,
        "forbidden" | "cancelled" => Error::Forbidden,
        _ if message.contains("http 401") => Error::AuthRequired,
        _ if message.contains("http 403") || message.contains("http 404") => Error::Forbidden,
        _ if message.contains("http 422") || message.contains("already exists") => {
            Error::RemoteRejected
        }
        _ => Error::Offline,
    }
}

impl Provider for GitHub {
    fn identity(
        &self,
        name: &str,
        create: bool,
        background: bool,
        scope: Scope,
    ) -> Result<Identity> {
        Handle::current()
            .block_on(repositories::private(name, create, background, scope))
            .map_err(github_error)
    }
    fn list(&self, page: u32, scope: Scope) -> Result<(Vec<Repository>, bool)> {
        Handle::current()
            .block_on(repositories::list(page, scope))
            .map_err(github_error)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    Read,
    Manage,
    Save,
}

pub struct HomeRepo {
    root: PathBuf,
    device: String,
    scope: Scope,
    remote: Arc<dyn Provider>,
    changed: Changes,
    current: Mutex<Option<Arc<Binding>>>,
    transition: Mutex<()>,
    curator: OnceLock<Arc<dyn CuratorPort>>,
    #[cfg(feature = "test-support")]
    manual_sync: bool,
    started: tokio::sync::OnceCell<()>,
    wake: Notify,
}

impl HomeRepo {
    /// Construction is cheap. No directory or GitHub operation until an owner
    /// connects or a previously persisted binding is found.
    pub fn new(profile: &Path, device: String, scope: Scope, changed: Changes) -> Arc<Self> {
        Arc::new(Self {
            root: profile.join("home-repo"),
            device,
            scope,
            remote: Arc::new(GitHub),
            changed,
            current: Mutex::default(),
            transition: Mutex::default(),
            curator: OnceLock::new(),
            #[cfg(feature = "test-support")]
            manual_sync: false,
            started: tokio::sync::OnceCell::new(),
            wake: Notify::new(),
        })
    }

    pub fn owner_device(&self) -> &str {
        &self.device
    }

    pub fn register_curator(&self, port: Arc<dyn CuratorPort>) -> Result<()> {
        self.curator.set(port).map_err(|_| Error::CuratorBusy)?;
        self.wake.notify_one();
        Ok(())
    }

    fn port(&self) -> &dyn CuratorPort {
        self.curator
            .get()
            .map_or(&Unregistered as &dyn CuratorPort, |p| p.as_ref())
    }

    fn binding(&self) -> Result<Arc<Binding>> {
        self.current.relock().clone().ok_or(Error::NotConnected)
    }

    pub fn active_binding(&self) -> Option<String> {
        self.binding().ok().map(|b| b.id.clone())
    }

    pub fn peer_grant(&self, binding: &str, key: &str) -> HomeRepoGrant {
        self.binding()
            .ok()
            .filter(|b| b.id == binding)
            .map(|b| b.grant(key))
            .unwrap_or_default()
    }

    pub fn verified(&self) -> bool {
        self.binding()
            .is_ok_and(|b| b.verified.load(Ordering::Acquire) && b.active.load(Ordering::Acquire))
    }

    /// Hold the exact trust relationship, including across a disconnect and
    /// reconnect to the same repository. Called again on every tool result.
    /// The predicate can run under the local save lock, so it takes no locks.
    pub fn agent_binding(&self) -> Result<(String, u64, Authority)> {
        let binding = self.binding()?;
        let epoch = binding.epoch.load(Ordering::SeqCst);
        let weak = Arc::downgrade(&binding);
        let access: Authority = Arc::new(move || {
            weak.upgrade().is_some_and(|b| {
                b.active.load(Ordering::Acquire)
                    && b.verified.load(Ordering::Acquire)
                    && !b.scope.cancelled()
                    && b.epoch.load(Ordering::SeqCst) == epoch
            })
        });
        if !access() {
            return Err(Error::Forbidden);
        }
        Ok((binding.id.clone(), epoch, access))
    }

    /// Recheck a prepared excerpt just before delivery, without waiting for
    /// the indexer or contacting a remote. A concurrent edit skips recall.
    pub fn agent_revision(&self, id: &str) -> Option<u64> {
        let binding = self.binding().ok()?;
        let local = binding.local.try_lock().ok()?;
        if binding.id != id
            || !binding.verified.load(Ordering::Acquire)
            || !binding.active.load(Ordering::Acquire)
            || !local.index_ready
            || local.blocked.is_some()
            || local.sync == SyncState::Blocked
        {
            return None;
        }
        local.index.generation().ok()
    }

    /// Explicit parallel reads wait for each other. Automatic recall uses
    /// the non-blocking probe above and can proceed without a result.
    pub fn tool_revision(&self, id: &str, access: &Authority) -> Result<u64> {
        self.with_agent_index(id, access, |index, _| index.generation())
    }

    fn with_agent_index<T>(
        &self,
        id: &str,
        access: &Authority,
        run: impl FnOnce(&super::index::Index, u64) -> Result<T>,
    ) -> Result<T> {
        let binding = self.binding()?;
        let local = binding.local.relock();
        binding.live(access.as_ref())?;
        if binding.id != id
            || !binding.verified.load(Ordering::Acquire)
            || !local.index_ready
            || local.blocked.is_some()
            || local.sync == SyncState::Blocked
        {
            return Err(Error::Forbidden);
        }
        let result = run(&local.index, binding.epoch.load(Ordering::SeqCst))?;
        binding.live(access.as_ref())?;
        Ok(result)
    }

    pub fn agent_outcome(
        &self,
        id: &str,
        path: &str,
        blob: &str,
        passed: bool,
        access: &Authority,
    ) -> Result<()> {
        self.with_agent_index(id, access, |index, _| index.outcome(path, blob, passed))
    }

    /// Only a host that already resolved an authorized graph edge may issue
    /// a section reference. The page's read API cannot issue one by path.
    pub fn linked_section(
        &self,
        id: &str,
        path: &str,
        blob: &str,
        heading: Option<&str>,
        access: &Authority,
    ) -> Result<String> {
        self.with_agent_index(id, access, |index, epoch| {
            index.linked_section(path, blob, heading, id, epoch)
        })
    }

    /// Serialize a vote or aggregate update with saves and binding changes.
    /// A vote is acknowledged only after the WAL write succeeds. Do no I/O
    /// or callbacks into the service from inside the update.
    pub fn curator_record<T, R>(
        &self,
        id: &str,
        head: Option<&str>,
        slot: super::curator::Record<'_>,
        access: &Authority,
        update: impl FnOnce(&mut T) -> Result<(R, bool)>,
    ) -> Result<R>
    where
        T: serde::Serialize + serde::de::DeserializeOwned + Default,
    {
        let binding = self.binding()?;
        let local = binding.local.relock();
        binding.live(access.as_ref())?;
        if binding.id != id
            || !binding.verified.load(Ordering::Acquire)
            || local.blocked.is_some()
            || local.sync == SyncState::Blocked
        {
            return Err(Error::Forbidden);
        }
        if let Some(expected) = head
            && (local.sync != SyncState::Clean
                || local.inbox.get::<String>("head")?.as_deref() != Some(expected))
        {
            return Err(Error::CuratorBusy);
        }
        let key = slot.key();
        let mut record = local.inbox.get::<T>(&key)?.unwrap_or_default();
        let (value, changed) = update(&mut record)?;
        binding.live(access.as_ref())?;
        if changed {
            local.inbox.put(&key, &record)?;
        }
        binding.live(access.as_ref())?;
        Ok(value)
    }

    fn notify(&self, binding: &Binding) {
        if !self.scope.cancelled()
            && let Ok(snapshot) = binding.snapshot()
        {
            (self.changed)(snapshot);
        }
    }

    fn restore(&self) -> Result<()> {
        let _guard = self.transition.relock();
        if self.current.relock().is_some() || !self.root.try_exists()? {
            return Ok(());
        }
        storage::directory(&self.root)?;
        let Some(id) = storage::load::<Option<String>>(&self.root.join("active.json"))?.flatten()
        else {
            return Ok(());
        };
        if id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::InvalidPath);
        }
        let dir = self.root.join(&id);
        storage::directory(&dir)?;
        let identity: Identity =
            storage::load(&dir.join("binding.json"))?.ok_or(Error::InvalidPath)?;
        if id != Binding::key(&identity)? {
            return Err(Error::InvalidPath);
        }
        let binding = Binding::open(
            &self.root,
            identity,
            self.remote.clone(),
            self.scope.clone(),
            false,
        )?;
        *self.current.relock() = Some(Arc::new(binding));
        Ok(())
    }

    fn connect(&self, request: &Value, access: &Access<'_>) -> Result<Value> {
        let _guard = self.transition.relock();
        if self.current.relock().is_some() {
            return Err(Error::RevisionConflict);
        }
        let name = request["repository"]
            .as_str()
            .filter(|n| !n.is_empty() && n.len() <= 140)
            .ok_or(Error::InvalidPath)?;
        if !access() {
            return Err(Error::Forbidden);
        }
        let identity =
            self.remote
                .identity(name, request["op"] == "create", false, self.scope.clone())?;
        if !access() {
            return Err(Error::Forbidden);
        }
        let binding = Arc::new(Binding::open(
            &self.root,
            identity,
            self.remote.clone(),
            self.scope.clone(),
            true,
        )?);
        let job = SyncJob {
            access,
            device: &self.device,
            port: self.port(),
            background: false,
        };
        if let Err(error) = binding.sync(&job, &json!({"op":"sync"})) {
            // A verified re-connect must leave the owner a way to resolve
            // pending conflicts or inspect external changes after disconnect.
            if error != Error::RevisionConflict
                || !binding.verified.load(Ordering::Acquire)
                || binding
                    .local
                    .relock()
                    .inbox
                    .get::<String>("head")?
                    .is_none()
            {
                return Err(error);
            }
        }
        binding.live(access)?;
        storage::save(&self.root.join("active.json"), &binding.id)?;
        *self.current.relock() = Some(binding.clone());
        if self.started.initialized() {
            super::watch::start(&binding, self.changed.clone());
        }
        self.notify(&binding);
        Ok(json!({"snapshot":binding.snapshot()?}))
    }

    fn disconnect(&self, binding: &Binding) -> Result<Value> {
        let _guard = self.transition.relock();
        if self.active_binding().as_deref() != Some(&binding.id) {
            return Err(Error::Forbidden);
        }
        let revoke = binding.disconnect();
        self.current.relock().take();
        let saved = storage::save(&self.root.join("active.json"), &Value::Null);
        self.notify(binding);
        revoke?;
        saved?;
        Ok(json!({"snapshot":null}))
    }

    fn run(
        self: &Arc<Self>,
        channel: Channel,
        mut request: Value,
        authority: &Authority,
        pin: Option<String>,
    ) -> Result<Value> {
        let access = authority.as_ref();
        if !request.is_object() || !access() || self.scope.cancelled() {
            return Err(Error::Forbidden);
        }
        let op = request["op"].as_str().unwrap_or_default().to_owned();
        if let Some(target) = request.get("ownerDevice")
            && target.as_str() != Some(&self.device)
        {
            return Err(Error::Forbidden);
        }
        if channel == Channel::Read && op == "repositories" {
            let page = u32::try_from(request["page"].as_u64().unwrap_or(1))
                .map_err(|_| Error::InvalidPath)?;
            let (repositories, more) = self.remote.list(page, self.scope.clone())?;
            return Ok(json!({"op":op,"repositories":repositories,"hasMore":more}));
        }
        if channel == Channel::Manage && matches!(op.as_str(), "connect" | "create") {
            return self.connect(&request, access);
        }
        let binding = match self.binding() {
            Ok(binding) => binding,
            Err(Error::NotConnected) if channel == Channel::Read && op == "status" => {
                return Ok(json!({"op":"status","snapshot":null,"repository":null}));
            }
            Err(error) => return Err(error),
        };
        if let Some(id) = request.get("binding")
            && id.as_str() != Some(&binding.id)
        {
            return Err(Error::Forbidden);
        }
        if let Some(map) = request.as_object_mut() {
            map.remove("binding");
            map.remove("ownerDevice");
        }
        binding.live(access)?;
        let result = match channel {
            Channel::Read => {
                let mut result = binding.read(&request)?;
                if op == "status" {
                    result["snapshot"]["curator"] = json!(Engine::selected(self.port().model()));
                }
                return Ok(result);
            }
            Channel::Save => {
                let result = binding.save(&request, access);
                if result.is_ok() {
                    if let Some(path) = request["path"].as_str() {
                        binding.retries.relock().remove(path);
                    }
                    self.wake.notify_one();
                } else if matches!(result, Err(Error::DiskFull)) {
                    drop(self.retry_save(&binding, request, authority.clone()));
                }
                result
            }
            Channel::Manage => {
                let outcome = match op.as_str() {
                    "disconnect" => return self.disconnect(&binding),
                    "grant" => {
                        let key = pin.ok_or(Error::Forbidden)?;
                        let grant = HomeRepoGrant::deserialize(&request["grant"])
                            .map_err(|_| Error::Forbidden)?;
                        binding.set_grant(key, grant)
                    }
                    "reindex" => {
                        let mut local = binding.local.relock();
                        if let Some(error) = local.blocked {
                            return Err(error);
                        }
                        binding.refresh(&mut local, true)
                    }
                    "sync" | "runCurator" | "revert" => {
                        let job = SyncJob {
                            access,
                            port: self.port(),
                            device: &self.device,
                            background: false,
                        };
                        let result = binding.sync(&job, &request);
                        if op == "runCurator" && result == Err(Error::CuratorBusy) {
                            let local = binding.local.relock();
                            binding.live(access)?;
                            if binding.verified.load(Ordering::Acquire)
                                && local.sync != SyncState::Blocked
                                && local.blocked.is_none()
                                && local.inbox.expedite()?
                            {
                                self.wake.notify_one();
                            }
                        }
                        result
                    }
                    _ => return Err(Error::Forbidden),
                };
                outcome.and_then(|_| Ok(json!({"snapshot":binding.snapshot()?})))
            }
        };
        self.notify(&binding);
        result
    }

    /// The native host supplies the authority closure and pairing pin after
    /// resolving the real caller. Neither field is accepted from page JSON.
    pub async fn request(
        self: &Arc<Self>,
        channel: Channel,
        request: Value,
        access: Authority,
        pin: Option<String>,
    ) -> Result<Value> {
        let home = self.clone();
        tokio::task::spawn_blocking(move || {
            let result = home.run(channel, request, &access, pin);
            if !access() || home.scope.cancelled() {
                return Err(Error::Forbidden);
            }
            result
        })
        .await
        .map_err(|_| Error::RemoteRejected)?
    }

    /// Agent-facing submission, deliberately absent from the page channels.
    pub async fn propose(
        self: &Arc<Self>,
        submission: Submission,
        access: Authority,
    ) -> Result<String> {
        self.propose_priority(submission, access, false).await
    }

    /// A verified resolution of a known gap may move ahead of ordinary
    /// work. Priority is a native scheduling hint, outside the proposal.
    pub async fn propose_priority(
        self: &Arc<Self>,
        submission: Submission,
        access: Authority,
        priority: bool,
    ) -> Result<String> {
        let home = self.clone();
        tokio::task::spawn_blocking(move || {
            let binding = home.binding()?;
            let mut state = binding.local.relock();
            binding.live(access.as_ref())?;
            if let Some(error) = state.blocked {
                return Err(error);
            }
            if !binding.verified.load(Ordering::Acquire) || state.sync == SyncState::Blocked {
                return Err(Error::Forbidden);
            }
            let (key, changed) = state.inbox.propose(&submission, priority)?;
            if !changed {
                return Ok(key);
            }
            let due = state.inbox.due()?;
            drop(state);
            binding.bump();
            home.notify(&binding);
            if due {
                home.wake.notify_one();
            }
            Ok(key)
        })
        .await
        .map_err(|_| Error::RemoteRejected)?
    }

    pub async fn start(self: &Arc<Self>) -> Result<()> {
        #[cfg(feature = "test-support")]
        if self.manual_sync {
            return Ok(());
        }
        self.started
            .get_or_try_init(|| self.start_once())
            .await
            .copied()
    }

    async fn start_once(self: &Arc<Self>) -> Result<()> {
        let home = self.clone();
        tokio::task::spawn_blocking(move || home.restore())
            .await
            .map_err(|_| Error::RemoteRejected)??;
        if let Ok(binding) = self.binding() {
            super::watch::start(&binding, self.changed.clone());
        }
        let home = self.clone();
        tokio::spawn(async move {
            home.background().await;
        });
        Ok(())
    }

    const POLL: Duration = Duration::from_secs(120);
    const COALESCE: Duration = Duration::from_millis(750);

    fn sync_background(&self) -> Result<Duration> {
        let binding = self.binding()?;
        let job = SyncJob {
            access: &|| true,
            device: &self.device,
            port: self.port(),
            background: true,
        };
        let result = binding.sync(&job, &json!({"op":"sync"}));
        self.notify(&binding);
        let state = binding.local.relock();
        // A single batch may leave another ready. Re-read the durable queue
        // after the sync, including terminal refusals on a healthy binding.
        if state.sync == SyncState::Clean
            && result != Err(Error::CuratorBusy)
            && binding.verified.load(Ordering::Acquire)
            && self.curator.get().is_some()
            && let Some(remaining) = state.inbox.remaining(momo_base::clock::wall_ms())?
        {
            return Ok(if remaining.is_zero() {
                Self::COALESCE
            } else {
                remaining.min(Self::POLL)
            });
        }
        result?;
        Ok(Self::POLL)
    }

    async fn background(self: Arc<Self>) {
        let mut delay = Duration::ZERO;
        let mut disk_retry = 5;
        let mut busy_retry = Duration::from_secs(5);
        let mut hold = None;
        loop {
            let deadline = momo_base::clock::sleep(delay);
            tokio::pin!(deadline);
            tokio::select! {
                biased;
                _=self.scope.on_cancel()=>return,
                _=self.wake.notified()=>{
                    // Coalesce a burst of saves without delaying local durability.
                    tokio::select! {
                        _=self.scope.on_cancel()=>return,
                        _=&mut deadline=>{}
                        _=momo_base::clock::sleep(Self::COALESCE)=>{}
                    }
                }
                _=&mut deadline=>{}
            }
            let home = self.clone();
            let result = tokio::task::spawn_blocking(move || home.sync_background()).await;
            if matches!(result, Ok(Err(Error::DiskFull))) {
                hold.get_or_insert_with(|| {
                    momo_base::disk::full::WATCH.hold(&self.root.join("inbox.sqlite"))
                });
                delay = Duration::from_secs(disk_retry);
                disk_retry = (disk_retry * 2).min(60);
            } else {
                hold.take();
                disk_retry = 5;
                if matches!(result, Ok(Err(Error::CuratorBusy))) && self.curator.get().is_some() {
                    delay = busy_retry;
                    busy_retry = (busy_retry * 2).min(Self::POLL);
                } else {
                    busy_retry = Duration::from_secs(5);
                    delay = result.ok().and_then(Result::ok).unwrap_or(Self::POLL);
                }
            }
        }
    }
}
mod retry;
#[cfg(any(test, feature = "test-support"))]
impl HomeRepo {
    /// One local bare fixture for the service, lane and paired transport.
    pub fn test_server(dir: &Path) -> PathBuf {
        let remote = dir.join("server.git");
        let mut git = std::process::Command::new("git");
        for var in momo_base::run::GIT_SELECTOR_VARS {
            git.env_remove(var);
        }
        let result = git
            .current_dir(dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            )
            .args([
                "init",
                "--bare",
                "--template=",
                "--object-format=sha1",
                "--initial-branch=main",
                "server.git",
            ])
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        remote
    }
}

#[cfg(feature = "test-support")]
impl HomeRepo {
    /// Run one polling cycle on a blocking worker, including the normal
    /// eligibility checks for automatic curation.
    pub fn test_background_sync(&self) -> Result<()> {
        self.sync_background().map(|_| ())
    }

    /// Integration tests exercise the same fenced publisher against a local
    /// bare remote. No request field in the product can select a transport.
    pub fn test_with_remote(
        profile: &Path,
        device: &str,
        remote: &Path,
        public: Arc<std::sync::atomic::AtomicBool>,
    ) -> Arc<Self> {
        struct Local(PathBuf, Arc<std::sync::atomic::AtomicBool>);
        impl Provider for Local {
            fn identity(&self, name: &str, _: bool, _: bool, _: Scope) -> Result<Identity> {
                assert_eq!(name, "sample/home");
                Ok(Identity {
                    account: "1".into(),
                    repo: Repository {
                        id: "42".into(),
                        repository: name.into(),
                        branch: "main".into(),
                        private: !self.1.load(Ordering::Acquire),
                    },
                })
            }
            fn list(&self, _: u32, _: Scope) -> Result<(Vec<Repository>, bool)> {
                Ok((Vec::new(), false))
            }
            fn url(&self, _: &Identity) -> String {
                self.0.to_str().unwrap().into()
            }
        }
        assert!(remote.is_absolute() && remote.join("HEAD").is_file());
        let mut home = Self::new(profile, device.into(), Scope::detached(), Arc::new(|_| {}));
        Arc::get_mut(&mut home).unwrap().remote = Arc::new(Local(remote.to_owned(), public));
        // Integration fixtures explicitly drive sync. Don't leave a polling
        // task or watcher behind when a desktop test calls start().
        Arc::get_mut(&mut home).unwrap().manual_sync = true;
        home
    }
}

#[cfg(test)]
mod tests;
