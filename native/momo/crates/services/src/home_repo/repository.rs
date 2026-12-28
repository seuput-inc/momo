//! The clone and the two databases are siblings in a per-binding directory.
//! A local save finishes without waiting for the network or curator.
use std::collections::BTreeMap;
use std::fs::File;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use momo_base::clock::wall_ms;
use momo_base::gh::repositories::{Identity, valid_name};
use momo_base::relock::Relock;
use momo_base::server::Scope;
use momo_base::sha256_hex;
use momo_remote::remote::devices::HomeRepoGrant;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::diagnostics::Pipeline;
use super::git::Git;
use super::inbox::{Conflict, Edit, Inbox, Intent, Publication};
use super::index::Index;
use super::service::{Access, Provider};
use super::{Error, Result, firewall, storage};

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum SyncState {
    Clean,
    Pending,
    Offline,
    Conflict,
    Blocked,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Snapshot<'a> {
    binding: &'a str,
    generation: u64,
    head: Option<String>,
    sync: SyncState,
    pending_proposals: u64,
    index_ready: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<&'a Error>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Save {
    op_id: String,
    path: String,
    expected_blob: Option<String>,
    markdown: String,
    rename_from: Option<String>,
    remote_head: Option<String>,
}

pub(super) struct Local {
    pub inbox: Inbox,
    pub index: Index,
    pub sync: SyncState,
    pub error: Option<Error>,
    pub blocked: Option<Error>,
    pub index_ready: bool,
    /// The clean revision continuously observed while this device was idle.
    pub idle: Option<(String, u64)>,
}

pub(super) struct Binding {
    pub id: String,
    pub identity: Identity,
    pub git: Git,
    pub remote: Arc<dyn Provider>,
    pub scope: Scope,
    pub local: Mutex<Local>,
    pub pipeline: Pipeline,
    pub active: AtomicBool,
    pub verified: AtomicBool,
    pub flight: Mutex<u64>,
    grants: Mutex<BTreeMap<String, HomeRepoGrant>>,
    grant_changes: Mutex<()>,
    pub epoch: AtomicU64,
    generation: AtomicU64,
    pub retries: Mutex<BTreeMap<String, Arc<()>>>,
    pub watcher: Mutex<Option<notify::RecommendedWatcher>>,
    _writer: Writer,
}

struct Writer(File);

impl Writer {
    fn acquire(marker: &Path) -> Result<Self> {
        let writer = File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(marker)?;
        writer.try_lock().map_err(|_| Error::CuratorBusy)?;
        Ok(Self(writer))
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        // A concurrent fork can keep the open file description alive until exec.
        // Release the lock when the binding's last field drops, even then.
        let _ = self.0.unlock();
    }
}

impl Binding {
    pub fn key(identity: &Identity) -> Result<String> {
        let repo = &identity.repo;
        if !repo.private {
            return Err(Error::Forbidden);
        }
        Self::repository_key(&repo.repository, &repo.id, &identity.account)
    }

    /// A paired record carries no URL or credentials. Check its shape before
    /// asking the local GitHub account about this exact repository.
    pub fn repository_key(repository: &str, repo_id: &str, account: &str) -> Result<String> {
        let numeric = |s: &str| {
            s.parse::<u64>()
                .is_ok_and(|id| id != 0 && id.to_string() == s)
        };
        if !valid_name(repository) || !numeric(repo_id) || !numeric(account) {
            return Err(Error::Forbidden);
        }
        Ok(sha256_hex(format!("github.com/{repo_id}").as_bytes()))
    }

    pub fn open(
        root: &Path,
        identity: Identity,
        remote: Arc<dyn Provider>,
        scope: Scope,
        verified: bool,
    ) -> Result<Self> {
        let id = Self::key(&identity)?;
        let dir = root.join(&id);
        storage::directory(root)?;
        storage::directory(&dir)?;
        let marker = dir.join("writer.lock");
        storage::regular(&marker)?;
        let writer = Writer::acquire(&marker)?;
        let config = dir.join("binding.json");
        if let Some(previous) = storage::load::<Identity>(&config)? {
            if previous != identity {
                return Err(Error::Forbidden);
            }
        } else {
            storage::save(&config, &identity)?;
        }
        let git = Git::new(
            dir.join("repo"),
            &identity,
            scope.clone(),
            remote.url(&identity),
        )?;
        git.initialize()?;
        let inbox = Inbox::open(&dir.join("inbox.sqlite"))?;
        // Restore rights only on resume. An explicit connect creates a
        // new trust relationship, even with the same GitHub repository.
        let grants = if verified {
            inbox.remove("grants")?;
            BTreeMap::new()
        } else {
            inbox.get("grants")?.unwrap_or_default()
        };
        let blocked: Option<Error> = inbox.get("blocked")?;
        let index = Index::open(&dir.join("index.sqlite"))?;
        let sync = if blocked.is_some() {
            SyncState::Blocked
        } else {
            SyncState::Pending
        };
        let binding = Self {
            id,
            identity,
            remote,
            git,
            scope,
            pipeline: inbox.1.clone(),
            local: Mutex::new(Local {
                inbox,
                index,
                sync,
                error: blocked.clone(),
                blocked,
                index_ready: false,
                idle: None,
            }),
            active: AtomicBool::new(true),
            verified: AtomicBool::new(verified && sync != SyncState::Blocked),
            flight: Mutex::default(),
            grants: Mutex::new(grants),
            grant_changes: Mutex::default(),
            epoch: AtomicU64::new(wall_ms()),
            generation: AtomicU64::new(wall_ms()),
            watcher: Mutex::default(),
            retries: Mutex::default(),
            _writer: writer,
        };
        if sync != SyncState::Blocked {
            let mut state = binding.local.relock();
            if let Err(error) = binding
                .recover_save(&mut state)
                .and_then(|_| binding.refresh(&mut state, false))
            {
                state.error = Some(error);
                state.sync = SyncState::Blocked;
            }
        }
        Ok(binding)
    }

    pub fn bump(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
    }

    pub fn grant(&self, key: &str) -> HomeRepoGrant {
        if !self.verified.load(Ordering::Acquire) || !self.active.load(Ordering::Acquire) {
            return HomeRepoGrant::default();
        }
        self.grants.relock().get(key).cloned().unwrap_or_default()
    }

    pub fn set_grant(&self, key: String, grant: HomeRepoGrant) -> Result<()> {
        let _change = self.grant_changes.relock();
        // Revocation takes effect before a slow rebuild or a failed disk
        // write. Additional rights become visible only after they are durable.
        if let Some(current) = self.grants.relock().get_mut(&key) {
            current.read &= grant.read;
            current.manage &= grant.manage;
            current.save &= grant.save;
            self.epoch.fetch_add(1, Ordering::SeqCst);
            self.bump();
        }
        let local = self.local.relock();
        self.live(&|| true)?;
        if let Some(error) = &local.blocked
            && grant != HomeRepoGrant::default()
        {
            return Err(error.clone());
        }
        let mut grants = self.grants.relock();
        let mut next = grants.clone();
        if grant == HomeRepoGrant::default() {
            next.remove(&key);
        } else {
            next.insert(key, grant);
        }
        local.inbox.put("grants", &next)?;
        *grants = next;
        self.epoch.fetch_add(1, Ordering::SeqCst);
        self.bump();
        Ok(())
    }

    pub fn disconnect(&self) -> Result<()> {
        // Invalidate in-flight authority before waiting for the disk.
        self.active.store(false, Ordering::Release);
        self.revoke_grants()
    }

    pub fn revoke_grants(&self) -> Result<()> {
        let _change = self.grant_changes.relock();
        self.grants.relock().clear();
        self.retries.relock().clear();
        self.epoch.fetch_add(1, Ordering::SeqCst);
        self.bump();
        self.local.relock().inbox.remove("grants")
    }

    pub fn live(&self, access: &Access<'_>) -> Result<()> {
        if !self.active.load(Ordering::Acquire) || self.scope.cancelled() || !access() {
            return Err(Error::Forbidden);
        }
        Ok(())
    }

    pub fn snapshot(&self) -> Result<Value> {
        self.snapshot_of(&self.local.relock())
    }

    /// Changes sent to subscribers have a fixed, path-free wire format.
    /// The authorized status read adds its details under this same lock.
    pub fn snapshot_of(&self, state: &Local) -> Result<Value> {
        let snapshot = Snapshot {
            binding: &self.id,
            generation: self.generation.load(Ordering::SeqCst),
            head: state.inbox.get("head")?,
            sync: state.sync,
            pending_proposals: state.inbox.count()?,
            index_ready: state.index_ready,
            error: state.error.as_ref(),
        };
        Ok(json!(snapshot))
    }

    pub fn refresh(&self, state: &mut Local, rebuild: bool) -> Result<()> {
        let head: Option<String> = state.inbox.get("head")?;
        let old = state.index.generation()?;
        state.index_ready = false;
        let generation = if rebuild {
            state.index.rebuild(&self.git.root, head.as_deref())?
        } else {
            state.index.reconcile(&self.git.root, head.as_deref())?
        };
        state.index_ready = true;
        if old != generation {
            self.bump();
        }
        Ok(())
    }

    pub fn read(&self, request: &Value, port: &dyn super::curator::CuratorPort) -> Result<Value> {
        let op = request["op"].as_str().ok_or(Error::Forbidden)?;
        let state = if request["automatic"] == true {
            // Automatic retrieval has a short local budget. Never wait behind
            // a full rebuild or a large incoming Git tree.
            self.local.try_lock().map_err(|_| Error::IndexRebuilding)?
        } else {
            self.local.relock()
        };
        if let Some(error) = &state.blocked {
            return Err(error.clone());
        }
        let limit = request["limit"].as_u64().unwrap_or(50) as usize;
        match op {
            "inbox" | "learning" => {
                let mut result = state.inbox.list(
                    op == "learning",
                    limit,
                    request["offset"].as_u64().unwrap_or(0) as usize,
                    |submission| port.private_submission(submission).unwrap_or(true),
                )?;
                if op == "learning" {
                    drop(state);
                    // Missing local Git objects must not hide the durable receipts.
                    let _ = self
                        .git
                        .changed_documents(&mut result, "receipts", "commit");
                }
                Ok(result)
            }
            "conflicts" => {
                let conflicts = state.inbox.conflicts()?;
                for c in &conflicts {
                    for text in [&c.local, &c.remote, &c.base].into_iter().flatten() {
                        firewall::validate_file(&c.path, text.as_bytes())?;
                    }
                }
                Ok(json!({"op":op,"conflicts":conflicts}))
            }
            "history" | "diff" => {
                let head: String = state.inbox.get("head")?.ok_or(Error::NotConnected)?;
                drop(state);
                if op == "history" {
                    self.git.history(
                        &head,
                        request["path"].as_str(),
                        limit,
                        request["offset"].as_u64().unwrap_or(0),
                    )
                } else {
                    self.git
                        .diff(&head, request["oid"].as_str().ok_or(Error::InvalidPath)?)
                }
            }
            _ if !state.index_ready => Err(Error::IndexRebuilding),
            "health" => {
                let mut health = state.index.health(
                    wall_ms(),
                    state.inbox.quarantined()?,
                    state.inbox.count()?,
                )?;
                health["pipeline"] = self.pipeline_snapshot(&state);
                Ok(health)
            }
            _ => state
                .index
                .query(request, &self.id, self.epoch.load(Ordering::Acquire)),
        }
    }

    /// Completing a WAL entry may account for writes that reached disk, but
    /// must not repeat an unconfirmed replacement with expired authority. Keep
    /// both versions available when an editor changed the file during a crash.
    pub(super) fn recover_save(&self, state: &mut Local) -> Result<()> {
        if let Some(intent) = state.inbox.get::<Intent>("writing")? {
            let head: String = state.inbox.get("head")?.ok_or(Error::NotConnected)?;
            let mut interrupted = Vec::new();
            for (before, edit) in &intent.writes {
                edit.check()?;
                let current = firewall::read(&self.git.root, &edit.path)?;
                if current == edit.text {
                    continue;
                }
                let base = if let Some(previous) = state
                    .inbox
                    .edits()?
                    .into_iter()
                    .find(|saved| saved.path == edit.path && &saved.blob() == before)
                {
                    previous.text
                } else {
                    let tree = self.git.tree(Some(&head))?;
                    self.git.document(&edit.path, tree.get(&edit.path))?
                };
                interrupted.push(Conflict {
                    path: edit.path.clone(),
                    base,
                    local: edit.text.clone(),
                    remote: current,
                    remote_head: edit.resolved.clone().unwrap_or_else(|| head.clone()),
                    working_tree: true,
                });
            }
            self.finish_save(state, &intent, interrupted)?;
        }
        if !state.inbox.conflicts()?.is_empty() {
            state.sync = SyncState::Conflict;
            state.error = Some(Error::RevisionConflict);
        }
        Ok(())
    }

    fn finish_save(
        &self,
        state: &mut Local,
        intent: &Intent,
        interrupted: Vec<Conflict>,
    ) -> Result<Option<String>> {
        let blob = state.inbox.finish_save(intent, interrupted)?;
        if state.inbox.conflicts()?.is_empty() {
            state.sync = SyncState::Pending;
            state.error = None;
        } else {
            state.sync = SyncState::Conflict;
            state.error = Some(Error::RevisionConflict);
        }
        self.bump();
        let head: Option<String> = state.inbox.get("head")?;
        let paths = intent
            .writes
            .iter()
            .map(|(_, edit)| edit.path.clone())
            .collect::<Vec<_>>();
        state.index_ready = false;
        match state.index.update(&self.git.root, head.as_deref(), &paths) {
            Ok(_) => state.index_ready = true,
            Err(error) => state.error = Some(error),
        }
        Ok(blob)
    }

    pub fn save(&self, request: &Value, access: &Access<'_>) -> Result<Value> {
        if request.get("expectedBlob").is_none() || !request.is_object() {
            return Err(Error::InvalidPath);
        }
        let input = Save::deserialize(request).map_err(|_| Error::InvalidPath)?;
        if input.op_id.trim().is_empty() || input.op_id.len() > 128 {
            return Err(Error::InvalidPath);
        }
        if input.path == ".gitignore" || input.rename_from.as_deref() == Some(".gitignore") {
            return Err(firewall::Reason::Protected.at(".gitignore"));
        }
        firewall::validate_file(&input.path, input.markdown.as_bytes())?;
        super::index::check_metadata(&input.path, &input.markdown)?;
        let fingerprint = sha256_hex(&serde_json::to_vec(&input).map_err(|_| Error::InvalidPath)?);
        let mut state = self.local.relock();
        self.live(access)?;
        if let Some(error) = &state.blocked {
            return Err(error.clone());
        }
        self.recover_save(&mut state)?;
        if let Some(blob) = state.inbox.receipt(&input.op_id, &fingerprint)? {
            drop(state);
            return Ok(json!({"snapshot":self.snapshot()?,"blob":blob}));
        }
        let source = input.rename_from.as_deref().unwrap_or(&input.path);
        let actual = firewall::writable_blob(&self.git.root, source)?;
        if actual != input.expected_blob {
            return Err(Error::RevisionConflict);
        }
        if let Some(pending) = state.inbox.get::<Publication>("publication")? {
            // A response can be lost indefinitely. Continue editing any file
            // that materializing the prepared tree will leave unchanged.
            let head: Option<String> = state.inbox.get("head")?;
            let before = Git::overlay(self.git.tree(head.as_deref())?, &pending.edits);
            let after = self.git.tree(Some(&pending.oid))?;
            if before.get(source) != after.get(source)
                || before.get(&input.path) != after.get(&input.path)
            {
                return Err(Error::RevisionConflict);
            }
        }
        let mut writes = Vec::new();
        let conflicts = state.inbox.conflicts()?;
        let conflict = conflicts.iter().find(|c| c.path == source);
        if input.remote_head.as_deref() != conflict.map(|c| c.remote_head.as_str()) {
            return Err(Error::RevisionConflict);
        }
        if input.rename_from.is_some()
            && (actual.is_none()
                || conflict.is_some()
                || conflicts.iter().any(|other| other.path == input.path)
                || firewall::read(&self.git.root, &input.path)?.is_some())
        {
            return Err(Error::RevisionConflict);
        }
        let before = if input.rename_from.is_some() {
            None
        } else {
            actual.clone()
        };
        writes.push((
            before,
            Edit {
                path: input.path,
                text: Some(input.markdown),
                resolved: input.remote_head,
            },
        ));
        if let Some(old) = input.rename_from {
            writes.push((
                actual,
                Edit {
                    path: old,
                    text: None,
                    resolved: None,
                },
            ));
        }
        let mut total = 0usize;
        for edit in state
            .inbox
            .edits()?
            .iter()
            .filter(|edit| !writes.iter().any(|(_, next)| next.path == edit.path))
            .chain(writes.iter().map(|(_, next)| next))
        {
            total = total.saturating_add(edit.text.as_ref().map_or(0, String::len));
            firewall::check_batch(&edit.path, total)?;
        }
        let intent = Intent {
            op_id: input.op_id,
            fingerprint,
            writes,
        };
        self.live(access)?;
        state.inbox.put("writing", &intent)?;
        for (index, (before, edit)) in intent.writes.iter().enumerate() {
            if let Err(error) = self.live(access).and_then(|_| {
                firewall::write(
                    &self.git.root,
                    &edit.path,
                    before.as_deref(),
                    edit.text.as_deref(),
                )
            }) {
                if index == 0 {
                    state.inbox.remove("writing")?;
                } else {
                    self.recover_save(&mut state)?;
                }
                return Err(error);
            }
        }
        let blob = self
            .finish_save(&mut state, &intent, Vec::new())?
            .ok_or(Error::RevisionConflict)?;
        drop(state);
        Ok(json!({"snapshot":self.snapshot()?,"blob":blob}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_child_descriptor_cannot_keep_a_closed_binding_busy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("writer.lock");
        let owner = Writer::acquire(&path).unwrap();
        // Like fork before exec, keep the same open file description alive.
        let inherited = owner.0.try_clone().unwrap();
        assert!(matches!(Writer::acquire(&path), Err(Error::CuratorBusy)));
        drop(owner);
        let next = Writer::acquire(&path).unwrap();
        drop(inherited);
        assert!(matches!(Writer::acquire(&path), Err(Error::CuratorBusy)));
        drop(next);
    }
}
