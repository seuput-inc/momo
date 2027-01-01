//! A home repo may use only its explicit curator pool. The caller owns the
//! deterministic fallback and validates every edit returned by the model.

use super::{Failure, Reply, configured, generate_limited};
use crate::accounts::{AccountModelRef, AccountRegistry, AccountStatus, RegisteredAccount};
use crate::agent::registry::AdapterRegistry;
use crate::agent::types::BackendId;
use crate::usage::rotation::{self, WorkerPool};
use momo_services::home_repo::curator::check_prose;
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::Instant;

const ROLE: &str = "curator";
const TIMEOUT: Duration = Duration::from_secs(30);

/// The badge and local history share only a short model name. Custom catalogs
/// can supply arbitrary text, including credentials, URLs and account labels.
fn display_name(account: &RegisteredAccount, choice: &AccountModelRef) -> String {
    let name = account
        .cached_models
        .iter()
        .find(|row| {
            row.answers_to(&choice.model_id)
                && (choice.sub_provider.is_none() || row.sub_provider == choice.sub_provider)
        })
        .map(|row| row.name.as_str());
    // Aggregators often return "Vendor: Name" and "vendor/model" together.
    // A single catalog namespace can be dropped without accepting a URL or path.
    let id = match choice.model_id.split_once('/') {
        Some((vendor, model))
            if !vendor.is_empty()
                && vendor
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_".contains(c)) =>
        {
            model
        }
        _ => choice.model_id.as_str(),
    };
    name.into_iter()
        .chain([id])
        .map(str::trim)
        .find(|s| {
            !s.is_empty()
                && s.len() <= 96
                && s.chars()
                    .all(|c| c.is_alphanumeric() || " ._-()+:".contains(c))
                && !s.contains(&account.id)
                && !s.eq_ignore_ascii_case(&account.label)
                && check_prose(s).is_ok()
        })
        .unwrap_or_else(|| crate::agent::backend_display_name(account.backend))
        .to_owned()
}

/// Use the same usage book and provider grouping as a routed worker. Probes
/// neither reserve an assignment nor advance the turn among equally ranked models.
fn select(registry: &AccountRegistry, commit: bool) -> Option<(AccountModelRef, String)> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    if !registry.has_role_pool(ROLE) {
        return None;
    }
    let (accounts, config) = registry.launch_snapshot().ok()?;
    let models: Vec<_> = config.role_models(ROLE).collect();
    if models.is_empty() {
        return None;
    }
    let pool = WorkerPool {
        role: ROLE.into(),
        slot: if commit {
            NEXT.fetch_add(1, Ordering::Relaxed)
        } else {
            NEXT.load(Ordering::Relaxed)
        },
        ..Default::default()
    };
    let choice = pool
        .launch(
            &crate::usage::book_for_dir(registry.user_data()),
            &accounts,
            &models,
            config.rotation_strategy,
            commit,
        )
        .ok()?;
    let account = accounts
        .iter()
        .find(|a| a.id == choice.account_id && a.enabled && a.status == AccountStatus::Ready)?;
    let name = display_name(account, &choice);
    Some((choice, name))
}

/// Direct API resolves the bound account's key through the active profile.
/// A stale service must neither advertise nor use a different profile's pool.
fn active_registry(profile: &Path) -> Option<Arc<AccountRegistry>> {
    let registry = crate::accounts::shared_registry();
    (registry.user_data() == profile).then_some(registry)
}

pub(crate) fn curator_model(profile: &Path) -> Option<String> {
    select(active_registry(profile)?.as_ref(), false).map(|(_, name)| name)
}

/// The adapter must have reported an explicit usage rejection before any output.
pub(super) fn quota_error(backend: BackendId, code: &str, message: &str) -> Option<Failure> {
    rotation::quota_reason(code, message, backend).then(|| Failure::new("usage_limit", message))
}

/// A detached one-off task still owns its adapter and must stop it when the
/// caller times out or the service drops this future.
struct Cancel(watch::Sender<bool>);

impl Drop for Cancel {
    fn drop(&mut self) {
        self.0.send_replace(true);
    }
}

pub(crate) async fn curate(profile: &Path, prompt: String) -> Option<(String, String)> {
    let registry = active_registry(profile)?;
    let adapters = crate::agent::ipc::shared_service().registry().clone();
    run(registry, adapters, prompt, TIMEOUT).await
}

async fn run(
    registry: Arc<AccountRegistry>,
    adapters: Arc<AdapterRegistry>,
    prompt: String,
    timeout: Duration,
) -> Option<(String, String)> {
    let deadline = Instant::now() + timeout;
    let (cancel, token) = watch::channel(false);
    let _cancel = Cancel(cancel);
    tokio::time::timeout_at(deadline, async {
        let mut tried = HashSet::new();
        let mut rejection = None;
        loop {
            let accounts = registry.clone();
            let adapters = adapters.clone();
            // Account isolation may touch disk. Hold no account or usage lock
            // across startup, generation, shutdown or the next selection.
            let (choice, name, helper) = tokio::task::spawn_blocking(move || {
                if let Some(error) = rejection {
                    rotation::record_rejection(&accounts, &error).ok()?;
                }
                let (choice, name) = select(&accounts, true)?;
                let helper = configured(&adapters, &accounts, choice.clone(), ROLE, std::env::temp_dir()).ok()?;
                helper.spec.model.as_ref()?;
                Some((choice, name, helper))
            }).await.ok()??;
            // Some accounts have separate quota pools for different models.
            if !tried.insert((choice.account_id.clone(), choice.sub_provider.clone(), choice.model_id.clone())) {
                return None;
            }
            let remaining = deadline.checked_duration_since(Instant::now())?;
            let result = tokio::spawn(generate_limited(
                helper, prompt.clone(), token.clone(), remaining, Reply::Curator,
            )).await.ok()?;
            match result {
                Ok(text) => return (!text.trim().is_empty()).then_some((name, text)),
                Err(failure) if failure.reason == "usage_limit" => {
                    rejection = Some(rotation::Request {
                        account_id: choice.account_id,
                        provider: choice.sub_provider,
                        model: Some(choice.model_id),
                        error: Some(serde_json::json!({"code": "usage_limit_reached", "message": failure.detail})),
                        ..Default::default()
                    });
                }
                Err(_) => return None,
            }
        }
    }).await.ok()?
}

#[cfg(test)]
pub(super) mod tests;
