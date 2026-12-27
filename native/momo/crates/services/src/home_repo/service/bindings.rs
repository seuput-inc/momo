//! One local writer serializes owner selections, received versions and retries.
//! Only the version travels. The active clone and a deferred choice are kept
//! together in the profile so a crash cannot separate a disconnect from its clock.
use super::*;
use momo_base::clock::wall_ms;
use momo_remote::remote::identity::is_device_id;
use serde::Serialize;

mod organize;

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Target {
    repository: String,
    repo_id: String,
    account: String,
    binding: String,
}

impl Target {
    fn of(binding: &Binding) -> Self {
        Self {
            repository: binding.identity.repo.repository.clone(),
            repo_id: binding.identity.repo.id.clone(),
            account: binding.identity.account.clone(),
            binding: binding.id.clone(),
        }
    }

    fn check(&self, identity: &Identity) -> Result<()> {
        // The sending account never chooses our credentials. A different
        // local account must independently have push access to this same ID.
        if identity.repo.id != self.repo_id
            || !identity
                .repo
                .repository
                .eq_ignore_ascii_case(&self.repository)
            || Binding::key(identity)? != self.binding
        {
            return Err(Error::Forbidden);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
enum State {
    Connected(Target),
    Disconnected {},
}

// Field order is the LWW order. Even conflicting payloads with identical
// timestamps and writer IDs converge, with a tombstone winning that tie.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Record {
    updated_at_ms: u64,
    origin_device: String,
    state: State,
}

impl Record {
    fn validate(&self) -> Result<()> {
        if self.updated_at_ms == 0 || self.updated_at_ms >= 1 << 53 {
            return Err(Error::Forbidden);
        }
        if let State::Connected(target) = &self.state
            && Binding::repository_key(&target.repository, &target.repo_id, &target.account)?
                != target.binding
        {
            return Err(Error::Forbidden);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Pending {
    record: Record,
    auth_required: bool,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    record: Option<Record>,
    pending: Option<Pending>,
}

impl Selection {
    fn latest(&self) -> Option<&Record> {
        self.pending
            .as_ref()
            .map(|p| &p.record)
            .or(self.record.as_ref())
    }
}

#[derive(Default)]
pub(super) struct Current {
    pub(super) binding: Option<Arc<Binding>>,
    selection: Selection,
}

impl HomeRepo {
    fn check_access(&self, access: &Access<'_>) -> Result<()> {
        if self.scope.cancelled() || !access() {
            return Err(Error::Forbidden);
        }
        Ok(())
    }

    fn load_binding(&self, id: &str, target: Option<&Target>) -> Result<Arc<Binding>> {
        if id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::InvalidPath);
        }
        let dir = self.root.join(id);
        storage::directory(&dir)?;
        let identity: Identity =
            storage::load(&dir.join("binding.json"))?.ok_or(Error::InvalidPath)?;
        if id != Binding::key(&identity)? {
            return Err(Error::InvalidPath);
        }
        if let Some(target) = target {
            target.check(&identity)?;
        }
        Binding::open(
            &self.root,
            identity,
            self.remote.clone(),
            self.scope.clone(),
            false,
        )
        .map(Arc::new)
    }

    pub(super) fn restore(&self) -> Result<()> {
        let _guard = self.transition.relock();
        if self.current.relock().selection.latest().is_some() || !self.root.try_exists()? {
            return Ok(());
        }
        storage::directory(&self.root)?;
        let file = self.root.join("active.json");
        let Some(raw) = storage::load::<Value>(&file)? else {
            return Ok(());
        };
        let (selection, binding) = if raw.is_string() || raw.is_null() {
            // Before pairing this was an ID or null. Use the original file
            // time, never the time an offline machine happens to upgrade.
            let binding = raw
                .as_str()
                .map(|id| self.load_binding(id, None))
                .transpose()?;
            let updated_at_ms = file
                .metadata()?
                .modified()?
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis()
                .clamp(1, wall_ms().max(1).into()) as u64;
            let state = binding
                .as_ref()
                .map_or(State::Disconnected {}, |b| State::Connected(Target::of(b)));
            let record = Record {
                updated_at_ms,
                origin_device: self.device.clone(),
                state,
            };
            let selection = Selection {
                record: Some(record),
                pending: None,
            };
            self.persist(&selection)?;
            (selection, binding)
        } else {
            let selection: Selection =
                serde_json::from_value(raw).map_err(|_| Error::InvalidPath)?;
            if let Some(record) = &selection.record {
                record.validate()?;
            }
            if let Some(pending) = &selection.pending {
                pending.record.validate()?;
                if !matches!(pending.record.state, State::Connected(_))
                    || selection
                        .record
                        .as_ref()
                        .is_some_and(|r| r >= &pending.record)
                {
                    return Err(Error::InvalidPath);
                }
            }
            let binding = match selection.record.as_ref().map(|r| &r.state) {
                Some(State::Connected(target)) => {
                    Some(self.load_binding(&target.binding, Some(target))?)
                }
                _ => None,
            };
            (selection, binding)
        };
        *self.current.relock() = Current { binding, selection };
        Ok(())
    }

    fn persist(&self, selection: &Selection) -> Result<()> {
        storage::directory(&self.root)?;
        let file = self.root.join("active.json");
        match storage::save(&file, selection) {
            // write_kept owns the latest bytes until there is space. Memory
            // must agree with those bytes even before its retry succeeds.
            Err(Error::DiskFull) if momo_base::disk::saves::waiting_content(&file).is_some() => {
                Ok(())
            }
            result => result,
        }
    }

    fn local_record(&self, state: State) -> Record {
        let current = self.current.relock();
        let next = current
            .selection
            .latest()
            .map_or(1, |r| r.updated_at_ms + 1);
        Record {
            updated_at_ms: wall_ms().max(next),
            origin_device: self.device.clone(),
            state,
        }
    }

    fn selected(&self) {
        if !self.scope.cancelled() {
            (self.changed)(json!({"bindingChanged":true}));
        }
    }

    fn commit_binding(&self, record: Record, binding: Option<Arc<Binding>>) -> Result<()> {
        let selection = Selection {
            record: Some(record),
            pending: None,
        };
        self.persist(&selection)?;
        let old = self.current.relock().binding.clone();
        let same = old
            .as_ref()
            .zip(binding.as_ref())
            .is_some_and(|(a, b)| Arc::ptr_eq(a, b));
        // A peer may have missed a disconnect and only see a newer connect
        // to the same repository. Its previous grants must still expire.
        let revoked = old.as_ref().map_or(Ok(()), |previous| {
            if same {
                previous.revoke_grants()
            } else {
                previous.disconnect()
            }
        });
        *self.current.relock() = Current {
            binding: binding.clone(),
            selection,
        };
        if !same
            && self.started.initialized()
            && let Some(binding) = binding
        {
            super::super::watch::start(&binding, self.changed.clone());
        }
        self.selected();
        revoked
    }

    /// Both paths use our own GitHub lookup, Git destination, preflight and
    /// publication checks. A peer can only select an existing repository.
    fn connect(
        &self,
        name: &str,
        create: bool,
        expected: Option<&Target>,
        access: &Access<'_>,
    ) -> Result<Arc<Binding>> {
        self.check_access(access)?;
        let identity =
            self.remote
                .identity(name, create, expected.is_some(), self.scope.clone())?;
        self.check_access(access)?;
        if let Some(target) = expected {
            target.check(&identity)?;
        }
        let id = Binding::key(&identity)?;
        let binding = match self.binding() {
            Ok(existing) if existing.id == id => {
                if existing.identity != identity {
                    return Err(Error::Forbidden);
                }
                existing
            }
            _ => Arc::new(Binding::open(
                &self.root,
                identity,
                self.remote.clone(),
                self.scope.clone(),
                true,
            )?),
        };
        if let Err(error) = binding.sync(&self.owner_sync(access), &json!({"op":"sync"})) {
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
        Ok(binding)
    }

    fn owner_sync<'a>(&'a self, access: &'a Access<'a>) -> SyncJob<'a> {
        SyncJob {
            access,
            device: &self.device,
            port: self.port(),
            background: false,
        }
    }

    pub(super) fn connect_local(&self, request: &Value, access: &Access<'_>) -> Result<Value> {
        let _guard = self.transition.relock();
        if self.active_binding().is_some() {
            return Err(Error::RevisionConflict);
        }
        let name = request["repository"]
            .as_str()
            .filter(|n| !n.is_empty() && n.len() <= 140)
            .ok_or(Error::InvalidPath)?;
        let binding = if request["op"] == "organize" {
            if request.get("ownerDevice").is_some() || request.get("binding").is_some() {
                return Err(Error::Forbidden);
            }
            self.organize(name, access)?
        } else {
            self.connect(name, request["op"] == "create", None, access)?
        };
        let record = self.local_record(State::Connected(Target::of(&binding)));
        self.commit_binding(record, Some(binding.clone()))?;
        Ok(json!({"snapshot":binding.snapshot()?}))
    }

    pub(super) fn disconnect_local(&self, request: &Value, access: &Access<'_>) -> Result<Value> {
        let _guard = self.transition.relock();
        self.check_access(access)?;
        if self
            .current
            .relock()
            .selection
            .latest()
            .is_none_or(|r| !matches!(r.state, State::Connected(_)))
        {
            return Err(Error::NotConnected);
        }
        if let Some(id) = request.get("binding")
            && (id.as_str().is_none() || id.as_str() != self.active_binding().as_deref())
        {
            return Err(Error::Forbidden);
        }
        self.commit_binding(self.local_record(State::Disconnected {}), None)?;
        Ok(json!({"snapshot":null}))
    }

    pub fn pending_repository(&self) -> Option<String> {
        let current = self.current.relock();
        let pending = current.selection.pending.as_ref()?;
        match &pending.record.state {
            State::Connected(target) if pending.auth_required => Some(target.repository.clone()),
            _ => None,
        }
    }

    fn defer(&self, pending: Option<Pending>) -> Result<()> {
        let mut selection = self.current.relock().selection.clone();
        if selection.pending != pending {
            selection.pending = pending;
            self.persist(&selection)?;
            self.current.relock().selection = selection;
            self.selected();
        }
        Ok(())
    }

    /// Called under transition. A blocked candidate never replaces the
    /// active clone. Only transient failures or missing credentials wait.
    fn apply_record(&self, record: Record, access: &Access<'_>) -> Result<()> {
        self.check_access(access)?;
        let binding = match &record.state {
            State::Disconnected {} => None,
            State::Connected(target) => {
                match self.connect(&target.repository, false, Some(target), access) {
                    Ok(binding) => Some(binding),
                    Err(
                        error @ (Error::AuthRequired
                        | Error::Offline
                        | Error::CuratorBusy
                        | Error::DiskFull),
                    ) => {
                        self.check_access(access)?;
                        return self.defer(Some(Pending {
                            record,
                            auth_required: error == Error::AuthRequired,
                        }));
                    }
                    Err(error) => return Err(error),
                }
            }
        };
        self.check_access(access)?;
        self.commit_binding(record, binding)
    }

    /// Native paired transport only. A missing value is a read, never a
    /// disconnect. Echoes and late deliveries cause no GitHub call or notice.
    pub async fn exchange_binding(
        self: &Arc<Self>,
        incoming: Option<Value>,
        check: Authority,
    ) -> Result<(Value, bool)> {
        self.start().await?;
        self.check_access(check.as_ref())?;
        let Some(value) = incoming.filter(|v| !v.is_null()) else {
            return Ok((json!(self.current.relock().selection.latest()), false));
        };
        let record: Record = serde_json::from_value(value).map_err(|_| Error::Forbidden)?;
        if !is_device_id(&record.origin_device) {
            return Err(Error::Forbidden);
        }
        record.validate()?;
        let home = self.clone();
        tokio::task::spawn_blocking(move || {
            let _guard = home.transition.relock();
            home.check_access(check.as_ref())?;
            let newer = home
                .current
                .relock()
                .selection
                .latest()
                .is_none_or(|local| &record > local);
            if newer {
                home.apply_record(record, check.as_ref())?;
            }
            home.check_access(check.as_ref())?;
            Ok((json!(home.current.relock().selection.latest()), newer))
        })
        .await
        .map_err(|_| Error::RemoteRejected)?
    }

    pub(super) fn retry_binding(&self) -> Result<bool> {
        let _guard = self.transition.relock();
        let Some(pending) = self.current.relock().selection.pending.clone() else {
            return Ok(false);
        };
        if let Err(error) = self.apply_record(pending.record, &|| true) {
            if !self.scope.cancelled() && !matches!(error, Error::DiskFull) {
                self.defer(None)?;
            }
            return Err(error);
        }
        Ok(self.current.relock().selection.pending.is_none())
    }

    /// Login and account refresh can complete while the page is closed or
    /// while the first GitHub request is still returning AuthRequired.
    pub fn github_authenticated(self: &Arc<Self>) {
        let home = self.clone();
        tokio::task::spawn_blocking(move || {
            let _ = home.retry_binding();
        });
    }
}
