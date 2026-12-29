use std::collections::BTreeSet;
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

use super::curator::{Admission, CuratorPort, Engine, Submission, Unregistered};
use super::repository::{Binding, SyncState};
use super::sync::Sync as SyncJob;
use super::{AgentDenial, Error, PipelineEvent, QuorumStatus, Result, storage};

mod bindings;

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
    current: Mutex<bindings::Current>,
    transition: Mutex<()>,
    unsaved_private: Mutex<BTreeSet<String>>,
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
            unsaved_private: Mutex::default(),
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

    /// Local to the profile, outside any clone or synced binding. The curator
    /// also reads this under the inbox lock, so never acquire that lock here.
    pub fn session_private(&self, session: &str, change: Option<bool>) -> Result<bool> {
        let key = momo_base::sha256_hex(session.as_bytes());
        let file = self.root.join(format!("private-{key}.json"));
        let mut unsaved = self.unsaved_private.relock();
        if change == Some(true) {
            // Even a failed write must veto this session's outstanding work.
            unsaved.insert(key.clone());
        }
        let saved = storage::load::<bool>(&file)?.unwrap_or(false);
        // write_kept owns ENOSPC retries and load sees its pending bytes.
        // A failure before reaching the writer has no such retry. Repair it
        // on the next lookup, unless the owner has since lifted the veto.
        let private = change.unwrap_or_else(|| saved || unsaved.contains(&key));
        if saved != private {
            storage::save(&file, &private)?;
        }
        unsaved.remove(&key);
        Ok(private)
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
        self.current
            .relock()
            .binding
            .clone()
            .ok_or(Error::NotConnected)
    }

    pub fn active_binding(&self) -> Option<String> {
        self.binding().ok().map(|b| b.id.clone())
    }

    pub fn record_pipeline(&self, id: &str, event: PipelineEvent) {
        if let Ok(binding) = self.binding()
            && binding.id == id
            && binding.active.load(Ordering::Acquire)
        {
            binding.pipeline.record(event);
        }
    }

    /// Non-submissions also matter, but must never create proposal rows.
    /// Only anonymous counters cross this boundary, never a tab or prompt.
    pub fn record_learning(&self, id: &str, outcome: super::LearningOutcome) {
        if let Ok(binding) = self.binding()
            && binding.id == id
            && binding.active.load(Ordering::Acquire)
        {
            // A turn must not take the index lock away from the next
            // automatic lookup. Flush with the queue, sync or disconnect.
            binding.pipeline.outcome(outcome);
        }
    }

    pub fn record_quorum(&self, id: &str, status: QuorumStatus) {
        if let Ok(binding) = self.binding()
            && binding.id == id
            && binding.active.load(Ordering::Acquire)
        {
            binding.pipeline.quorum(status);
        }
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
        self.checked_binding(false)
    }

    /// Only the native tool checks the caller and window before delivering
    /// a reason. Curator and peer callers retain their original errors.
    pub fn tool_binding(&self) -> Result<(String, u64, Authority)> {
        self.checked_binding(true)
    }

    fn checked_binding(&self, explain: bool) -> Result<(String, u64, Authority)> {
        let binding = match self.binding() {
            Err(Error::NotConnected) if explain && self.pending_repository().is_some() => {
                return Err(AgentDenial::SignIn.into());
            }
            other => other?,
        };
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
            // Never wait on the index lock at turn start. A revoked or
            // changing grant carries no information about the repository.
            if explain
                && let Ok(local) = binding.local.try_lock()
                && binding.active.load(Ordering::Acquire)
                && !binding.scope.cancelled()
                && binding.epoch.load(Ordering::SeqCst) == epoch
                && !binding.verified.load(Ordering::Acquire)
            {
                let reason = match local.blocked.as_ref().or(local.error.as_ref()) {
                    Some(Error::AuthRequired) => AgentDenial::SignIn,
                    _ if local.blocked.is_some() || local.sync == SyncState::Blocked => {
                        AgentDenial::Repository
                    }
                    _ => AgentDenial::FirstSync,
                };
                return Err(reason.into());
            }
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
        let local = Self::agent_local(&binding, id, access)?;
        if !local.index_ready {
            return Err(Error::IndexRebuilding);
        }
        let result = run(&local.index, binding.epoch.load(Ordering::SeqCst))?;
        binding.live(access.as_ref())?;
        Ok(result)
    }

    fn agent_local<'a>(
        binding: &'a Binding,
        id: &str,
        access: &Authority,
    ) -> Result<std::sync::MutexGuard<'a, super::repository::Local>> {
        let local = binding.local.relock();
        binding.live(access.as_ref())?;
        if binding.id != id || !binding.verified.load(Ordering::Acquire) {
            return Err(Error::Forbidden);
        }
        if local.blocked.is_some() || local.sync == SyncState::Blocked {
            return Err(if local.blocked.is_none() && !local.index_ready {
                Error::IndexRebuilding
            } else {
                AgentDenial::Repository.into()
            });
        }
        Ok(local)
    }

    /// The native worker verifier can replace live proofs only while its
    /// original grant is current. No page or tool request exposes this hook.
    pub fn seal_queued(
        &self,
        id: &str,
        source: &str,
        access: &Authority,
        seal: impl Fn(&str) -> Option<String>,
    ) -> Result<()> {
        let binding = self.binding()?;
        let mut local = Self::agent_local(&binding, id, access)?;
        local.inbox.seal_queued(source, seal)
    }

    /// A skill requires an independent pass for this exact admitted case.
    /// The same journal decides eligibility both before and after publication.
    pub fn repeated_source(
        &self,
        id: &str,
        key: &str,
        queued: &str,
        access: &Authority,
    ) -> Result<Option<String>> {
        let binding = self.binding()?;
        let repeated = Self::agent_local(&binding, id, access)?
            .inbox
            .repeated_check(key)?;
        // A queued lesson can be published together with its skill. After
        // publication only the active, matching page may get a backlink:
        // the adviser may have grouped it, or the owner may have changed it.
        let source = match repeated {
            None => None,
            Some((false, _)) => Some(queued.to_owned()),
            Some((true, proposal)) => self
                .port()
                .verified_target(id, &proposal)
                .map(|(path, _)| path),
        };
        binding.live(access.as_ref())?;
        Ok(source)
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

    /// Record an existing fingerprint observation only for the version that
    /// was actually checked. Diagnostics never open a project or run Git.
    pub fn agent_code_drift(
        &self,
        id: &str,
        revision: u64,
        path: &str,
        changed: bool,
        access: &Authority,
    ) -> Result<()> {
        let updated = self.with_agent_index(id, access, |index, _| {
            if index.generation()? != revision {
                return Err(Error::RevisionConflict);
            }
            index.record_code_drift(path, changed)
        })?;
        // An open inbox should see newly stale or revalidated documents.
        // Repeated recall of the same observation must stay quiet.
        if updated
            && let Ok(binding) = self.binding()
            && binding.id == id
        {
            binding.live(access.as_ref())?;
            binding.bump();
            self.notify(&binding);
        }
        Ok(())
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
        let local = Self::agent_local(&binding, id, access)?;
        if let Some(expected) = head {
            if local.sync != SyncState::Clean {
                return Err(Error::CuratorBusy);
            }
            // A pinned voter with a different clean HEAD is reachable.
            // Return only the existing code, never its actual revision.
            if local.inbox.get::<String>("head")?.as_deref() != Some(expected) {
                return Err(Error::RevisionConflict);
            }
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
        if channel == Channel::Manage && matches!(op.as_str(), "connect" | "create" | "organize") {
            return self.connect_local(&request, access);
        }
        if channel == Channel::Manage && op == "disconnect" {
            return self.disconnect_local(&request, access);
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
                if request["automatic"] == true && !binding.verified.load(Ordering::Acquire) {
                    return Err(Error::Forbidden);
                }
                if op != "status" {
                    return binding.read(&request, self.port()).map_err(Error::plain);
                }
                // The curator can read the ballot under the binding lock.
                // Resolve it first, then take one snapshot of the local journal and index.
                let curator = Engine::selected(self.port().model());
                let device = self.port().active_device(&binding.id);
                let local = binding.local.relock();
                let mut snapshot = binding.snapshot_of(&local)?;
                if let Some(blocked) = local.error.as_ref().and_then(Error::blocked) {
                    snapshot["blocked"] = json!(blocked);
                }
                snapshot["curator"] = json!(curator);
                snapshot["automation"] = json!({
                    "lastSyncAt": local.inbox.get::<u64>("lastSyncAt").ok().flatten(),
                    "curatorDevice": device,
                    "jitHits": local.inbox.jit_hits().unwrap_or_default(),
                    "autoSkills": local.index.auto_skills().unwrap_or_default(),
                    "pipeline": binding.pipeline_snapshot(&local),
                });
                return Ok(json!({"op":op,"snapshot":snapshot,"repository":binding.identity.repo}));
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
                let mut refactored = None;
                let outcome = match op.as_str() {
                    "grant" => {
                        let key = pin.ok_or(Error::Forbidden)?;
                        let grant = HomeRepoGrant::deserialize(&request["grant"])
                            .map_err(|_| Error::Forbidden)?;
                        binding.set_grant(key, grant)
                    }
                    "reindex" => {
                        let mut local = binding.local.relock();
                        if let Some(error) = &local.blocked {
                            return Err(error.clone());
                        }
                        binding.refresh(&mut local, true)
                    }
                    "sync" | "runCurator" | "runRefactor" | "revert" => {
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
                        result.map(|n| {
                            if op == "runRefactor" {
                                refactored = Some(n);
                            }
                        })
                    }
                    _ => return Err(Error::Forbidden),
                };
                outcome.and_then(|_| {
                    let mut reply = json!({"snapshot":binding.snapshot()?});
                    if let Some(n) = refactored {
                        reply["refactored"] = json!(n);
                    }
                    Ok(reply)
                })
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
        submission: impl Into<Admission> + Send + 'static,
        access: Authority,
        priority: bool,
    ) -> Result<String> {
        let home = self.clone();
        tokio::task::spawn_blocking(move || {
            let binding = home.binding()?;
            binding.live(access.as_ref())?;
            let admission = submission.into();
            let mut state = binding.local.relock();
            let mut verified = None;
            let mut target = None;
            if let Admission::Ready { submission, .. } = &admission
                && let Some((mut check, prior)) = state.inbox.recheck(submission)?
            {
                // The host may read the index and check current input files.
                // Never keep the binding lock over those calls.
                drop(state);
                if check == super::inbox::Recheck::Published {
                    target = home
                        .port()
                        .verified_target(&binding.id, &submission.proposal);
                }
                if !home.port().eligible(submission)? {
                    return Err(Error::Forbidden);
                }
                if check == super::inbox::Recheck::Queued && !home.port().eligible(&prior)? {
                    check = super::inbox::Recheck::ReplaceExpired;
                }
                verified = Some((check, prior.proof));
                state = binding.local.relock();
            }
            binding.live(access.as_ref())?;
            if let Some(error) = &state.blocked {
                return Err(error.clone());
            }
            if !binding.verified.load(Ordering::Acquire) || state.sync == SyncState::Blocked {
                return Err(Error::Forbidden);
            }
            let (result, changed) = match admission {
                Admission::Ready { submission, healed } => {
                    let (key, changed) =
                        state
                            .inbox
                            .propose(&submission, priority, healed, verified)?;
                    if changed
                        && state.index_ready
                        && let Some((path, blob)) = target
                    {
                        // The durable receipt survives a replaced or unavailable
                        // index. Never credit another revision with this pass.
                        let _ = state.index.outcome(&path, &blob, true);
                    }
                    (Ok(key), changed)
                }
                Admission::Rejected { key, kind, error } => {
                    let changed = error != Error::Forbidden
                        && state.inbox.quarantine(&key, kind, error.code())?;
                    (Err(error), changed)
                }
            };
            if !changed {
                return result;
            }
            let due = result.is_ok() && state.inbox.due()?;
            drop(state);
            binding.bump();
            home.notify(&binding);
            if due {
                home.wake.notify_one();
            }
            result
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
        if self.retry_binding()? {
            return Ok(Self::POLL);
        }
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
        let wake_time =
            |after: Duration| momo_base::clock::wall_ms().saturating_add(after.as_millis() as u64);
        let mut delay = Duration::ZERO;
        let mut disk_retry = 5;
        let mut busy_retry = Duration::from_secs(5);
        let mut hold = None;
        loop {
            let at = wake_time(delay);
            if let Ok(binding) = self.binding() {
                binding.pipeline.schedule(at);
            }
            let deadline = momo_base::clock::sleep(delay);
            tokio::pin!(deadline);
            tokio::select! {
                biased;
                _=self.scope.on_cancel()=>return,
                _=self.wake.notified()=>{
                    // Coalesce a burst of saves without delaying local durability.
                    if let Ok(binding) = self.binding() {
                        binding.pipeline.schedule(at.min(wake_time(Self::COALESCE)));
                    }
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
