//! This computer's account-rotation setting reaches its live omps from the core (was the per-tab loop of
//! `src/main/account-rotation.ts`, each Sidecar's `BridgeRelay` `account_rotation_set`).
//!
//! `pool.accountRotation` `{mode, userData?}` comes from main once the pref is stored (main keeps prefsStore's answer
//! cache and AccountsCoreBridge's mirror, which a core-side write would leave stale). The core then
//! - keeps `orchestration.json`'s `rotationStrategy` on the same mode (`momo_agent::accounts::rotation`), and
//! - sends `account_rotation_set {mode}` to the bridge of every local lane the pool owns (`Entry::local_lane`), outside
//!   the mirror's numbered order: a machine setting, applied to whichever omp the lane runs when it takes it.
//!
//! It answers with the lanes it sent to (`lanes`). Main pushes only to the tabs it holds that are not among them (a
//! bot chat or a tab still without a pool lane) and to the tabs it hosts for paired devices; a paired host's tabs
//! follow the host's own pref. A lane whose omp has no bridge yet refuses (`bridge_disconnected`) and gets the mode
//! when its bridge connects (Sidecar `syncAccountRotation`, from the stored pref).

use std::time::Duration;

use serde_json::{Value, json};

use super::state::Ctx;
use crate::accounts::RotationStrategy;
use crate::server::Fault;
use crate::sidecar::LocalLane;

/// The bridge method an omp applies the mode with (gui-bridge `account-rotation.ts`).
pub(super) const METHOD: &str = "account_rotation_set";

/// How long one lane's bridge may take to take the mode; a slower one is left to its next connect.
const BRIDGE_TIMEOUT: Duration = Duration::from_secs(10);

impl Ctx {
    /// Every local lane the pool owns, live or released and not yet let go of, by lane id. A paired host's tab and a
    /// hosted view run no omp here.
    pub(super) fn local_lanes(&self) -> Vec<(String, LocalLane)> {
        self.with(|pool| {
            pool.entries
                .iter()
                .chain(pool.detached.iter())
                .filter(|entry| entry.device.is_none() && !entry.hosted_view)
                .filter_map(|entry| Some((entry.page.lane.clone()?, entry.local_lane.clone()?)))
                .collect()
        })
    }
}

/// Send `mode` to each lane's bridge without waiting for the answers; returns the lane ids it went to.
fn push(lanes: Vec<(String, LocalLane)>, mode: RotationStrategy) -> Vec<String> {
    let params = json!({"mode": mode.as_str()});
    lanes
        .into_iter()
        .map(|(id, lane)| {
            let params = params.clone();
            tokio::spawn(async move {
                // An omp without the feature (`unsupported_omp`) stays stock; one without a bridge takes it on connect.
                let _ = lane.bridge(METHOD, &params, BRIDGE_TIMEOUT).await;
            });
            id
        })
        .collect()
}

/// `pool.accountRotation` on main's pool (`id`: a test's). No pool yet: no lane to reach, the orchestration still follows.
pub(crate) async fn account_rotation(id: Option<u64>, params: Value) -> Result<Value, Fault> {
    let mode = RotationStrategy::from_pref(params.get("mode"));
    let registry = match params["userData"].as_str().filter(|dir| !dir.is_empty()) {
        Some(dir) => crate::accounts::registry_for_dir(std::path::Path::new(dir)),
        None => crate::accounts::shared_registry(),
    };
    let lanes = super::on_pool(id, |ctx| {
        Box::pin(async move { ctx.map(|ctx| ctx.local_lanes()).unwrap_or_default() })
    })
    .await?;
    let lanes = push(lanes, mode);
    // The lanes have the mode either way; a refused orchestration write (a corrupt store, an account it names gone)
    // keeps its old strategy, as main's fire-and-forget `orchestration:update` did.
    let orchestration = crate::accounts::rotation::sync_orchestration(&registry, mode)
        .unwrap_or_else(|error| {
            eprintln!("momo-core: the orchestration did not take the account rotation: {error}");
            false
        });
    Ok(json!({"mode": mode.as_str(), "lanes": lanes, "orchestration": orchestration}))
}
