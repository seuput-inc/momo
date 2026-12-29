//! Only explicit role edits get a clock. Rotation, catalog refreshes, account
//! removal and session picks must never become a newer edit on another host.
use super::*;
use crate::agent::speed::SpeedMode;
use crate::usage::rotation::model_provider;
use serde_json::Value;

pub(super) type Roles = BTreeMap<String, Edit>;

// The content breaks ties between independent edits in the same millisecond.
// No device or account identifier is needed on the wire.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Edit {
    time: u64,
    models: Vec<Model>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Model {
    backend: BackendId,
    provider: String,
    id: String,
    effort: Option<String>,
    speed: SpeedMode,
}

impl Model {
    fn from_local(pick: &AccountModelRef, accounts: &[StoredAccount]) -> Option<Self> {
        let a = accounts
            .iter()
            .find(|a| a.id == pick.account_id && a.custom_base_url.is_none())?;
        let sub = pick.sub_provider.as_deref();
        let (row, implicit) = a
            .cached_models
            .iter()
            .find(|m| m.answers_to(&pick.model_id) && sub.is_none_or(|p| model_provider(m) == p))
            .map(|m| (m, None))
            .or_else(|| {
                super::super::models::effort_variant_on(&a.cached_models, &pick.model_id, sub)
                    .map(|(row, level)| (row, Some(level.to_owned())))
            })?;
        Some(Self {
            backend: a.backend,
            provider: model_provider(row).into(),
            id: row.id.clone(),
            effort: pick.effort.clone().or(implicit),
            speed: pick.speed,
        })
    }

    fn resolve(
        &self,
        accounts: &[StoredAccount],
        previous: Option<&AccountModelRef>,
    ) -> Option<AccountModelRef> {
        let (a, row) = accounts
            .iter()
            .filter(|a| {
                a.enabled
                    && a.status == AccountStatus::Ready
                    && a.backend == self.backend
                    && a.custom_base_url.is_none()
            })
            .filter_map(|a| {
                a.cached_models
                    .iter()
                    .find(|m| m.id == self.id && model_provider(m) == self.provider)
                    .map(|m| (a, m))
            })
            .min_by_key(|(a, _)| previous.is_none_or(|p| p.account_id != a.id))?;
        let mut pick = AccountModelRef {
            account_id: a.id.clone(),
            model_id: row.id.clone(),
            sub_provider: if a.backend == BackendId::Omp {
                Some(self.provider.clone())
            } else {
                row.sub_provider.clone()
            },
            speed: self.speed,
            effort: self.effort.clone(),
        };
        clamp_model_ref_effort(&mut pick, accounts);
        clamp_model_ref_speed(&mut pick, accounts);
        Some(pick)
    }
}

pub(super) fn record_edits(
    doc: &mut OrchestrationDocument,
    old: &OrchestrationConfig,
    new: &OrchestrationConfig,
    accounts: &[StoredAccount],
) {
    for (role, _) in OrchestrationConfig::settings_roles() {
        if old.role_models(role).eq(new.role_models(role)) {
            continue;
        }
        let previous = doc
            .local_role_times
            .remove(role)
            .or_else(|| doc.role_sync.get(role).map(|e| e.time))
            .unwrap_or_default();
        let time = now_unix_ms().max(previous.saturating_add(1));
        let Some(models) = new
            .role_models(role)
            .map(|p| Model::from_local(p, accounts))
            .collect::<Option<Vec<_>>>()
        else {
            doc.role_sync.remove(role);
            doc.local_role_times.insert(role.into(), time);
            continue;
        };
        doc.role_sync.insert(role.into(), Edit { time, models });
    }
}

impl AccountRegistry {
    /// Compare inside the same lock as local saves. A delayed read or offer
    /// cannot replace a newer local edit, even after a restart.
    pub fn exchange_roles(
        &self,
        incoming: Option<Value>,
        allowed: impl Fn() -> bool,
    ) -> Result<(Value, bool), String> {
        let incoming: Roles = incoming
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| "Invalid role edits")?
            .unwrap_or_default();
        if incoming.iter().any(|(k, e)| {
            !OrchestrationConfig::settings_roles().any(|(r, _)| r == k)
                || e.time > now_unix_ms().saturating_add(86_400_000)
                || e.models.len() > 128
                || e.models.iter().any(|m| {
                    m.id.is_empty()
                        || m.id.len() > 512
                        || m.provider.len() > 256
                        || m.effort.as_ref().is_some_and(|v| v.len() > 64)
                })
        }) {
            return Err("Invalid role edits".into());
        }
        let mut guard = self.state.relock();
        if !allowed() {
            return Err("Disconnected".into());
        }
        self.ensure_accounts_loaded(&mut guard)?;
        self.ensure_orchestration_loaded(&mut guard)?;
        let mut next = guard.orchestration_doc.clone();
        let accounts = &guard.accounts_doc.accounts;
        let mut advanced = false;
        for (role, edit) in incoming {
            if next.role_sync.get(&role).is_some_and(|old| old >= &edit)
                || next
                    .local_role_times
                    .get(&role)
                    .is_some_and(|time| *time >= edit.time)
            {
                continue;
            }
            let resolved = {
                let mut previous = next.config.role_models(&role);
                edit.models
                    .iter()
                    .map(|m| m.resolve(accounts, previous.next()))
                    .collect::<Option<Vec<_>>>()
            };
            let Some(mut pool) = resolved else {
                continue;
            };
            let primary = match role.as_str() {
                "defaultCoordinator" => &mut next.config.default_coordinator,
                "worker" => &mut next.config.worker,
                "review" => &mut next.config.review,
                "fastHelper" => &mut next.config.fast_helper,
                "design" => &mut next.config.design,
                "image" => &mut next.config.image,
                "curator" => &mut next.config.curator,
                _ => unreachable!(),
            };
            *primary = (!pool.is_empty()).then(|| pool.remove(0));
            if pool.is_empty() {
                next.config.role_alternates.remove(&role);
            } else {
                next.config.role_alternates.insert(role.clone(), pool);
            }
            next.local_role_times.remove(&role);
            next.role_sync.insert(role, edit);
            advanced = true;
        }
        if advanced {
            if !allowed() {
                return Err("Disconnected".into());
            }
            next.revision = next.revision.saturating_add(1);
            self.persist_orchestration(&next)?;
            guard.orchestration_doc = next;
        }
        let result =
            serde_json::to_value(&guard.orchestration_doc.role_sync).map_err(|e| e.to_string())?;
        drop(guard);
        if advanced {
            super::super::ipc::notify_orchestration_changed(self);
        }
        Ok((result, advanced))
    }
}
