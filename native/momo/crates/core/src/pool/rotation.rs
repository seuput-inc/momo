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

/// What the app says in its own words about an automatic account change, in the language of its windows.
async fn text(ctx: &Ctx, key: &str) -> Result<&'static str, Fault> {
    let profile = super::desktop_control::profile(ctx)?;
    let language = crate::prefs::ipc::ui_language(profile).await?;
    Ok(super::LABELS[key][language].as_str().unwrap_or_default())
}

/// The turn goes on with another account: its pages say which one, once per switch.
pub(super) async fn say_switched(ctx: &Ctx, tab: &str, decision: &Value) {
    let Some(label) = decision["label"].as_str().filter(|label| !label.is_empty()) else {
        return;
    };
    let key = if decision["authExpired"] == true {
        "accounts.authSwitched"
    } else {
        "accounts.quotaSwitched"
    };
    let Ok(text) = text(ctx, key).await else {
        return;
    };
    let _ = ctx.page_batch(
        tab,
        vec![
            json!({"type":"notice","level":"info","source":"account_rotation","message":text.replace("{label}", label)}),
        ],
        None,
    );
}

pub(super) async fn sign_in_again(ctx: &Ctx) -> &'static str {
    text(ctx, "accounts.authStopped")
        .await
        .unwrap_or(crate::usage::rotation::SIGN_IN_AGAIN)
}

/// Why a prompt every account refused was not sent, with the first reset when it is known.
pub(super) async fn stopped_text(ctx: &Ctx, reset_ms: &Value) -> Result<String, Fault> {
    let mut said = text(ctx, "accounts.quotaStopped").await?.to_owned();
    if let Some(time) = reset_ms
        .as_f64()
        .and_then(|ms| local_minute(ms as i64 / 1000))
    {
        let reset = text(ctx, "accounts.quotaReset").await?;
        said = format!("{said} {}", reset.replace("{time}", &time));
    }
    Ok(said)
}

/// `secs` since the epoch as this computer's clock shows it, to the minute.
fn local_minute(secs: i64) -> Option<String> {
    use momo_base::sys::{local_day, local_instant};
    let (year, month, day) = local_day(secs)?;
    let since_midnight = secs - local_instant(year, month, day, 0, 0)?;
    // A clock change earlier that day moves the hands by up to two hours.
    let (hour, minute) = (-8..=8)
        .map(|quarter| since_midnight + quarter * 900)
        .filter(|at| (0..86_400).contains(at))
        .map(|at| ((at / 3600) as u32, (at % 3600 / 60) as u32))
        .find(|&(hour, minute)| {
            local_instant(year, month, day, hour, minute).is_some_and(|at| at == secs - secs % 60)
        })?;
    Some(format!("{year}-{month:02}-{day:02} {hour:02}:{minute:02}"))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::desktop_resume::test_desktop;

    #[tokio::test]
    async fn an_automatic_switch_and_a_spent_account_are_told_in_the_windows_language() {
        let (profile, ctx) = test_desktop();
        let prefs = profile.path().join("prefs.json");
        let reset = momo_base::sys::local_instant(2026, 11, 9, 14, 20).unwrap() * 1000;
        for (language, switched, stopped, at) in [
            (
                "en",
                "Usage limit reached. Switched to Work.",
                "No eligible account has available quota.",
                "Next reset: 2026-11-09 14:20",
            ),
            (
                "ko",
                "사용 한도에 도달해 Work 계정으로 전환했어요.",
                "사용 가능한 잔여 한도가 확인된 계정이 없어요.",
                "다음 초기화: 2026-11-09 14:20",
            ),
        ] {
            std::fs::write(&prefs, json!({"language":language}).to_string()).unwrap();
            let words = text(&ctx, "accounts.quotaSwitched").await.unwrap();
            assert_eq!(words.replace("{label}", "Work"), switched);
            let answer = |reset: Value| {
                crate::pool::desktop_ask(
                    crate::pool::DESKTOP,
                    "quotaStopped",
                    json!({"reset":reset}),
                )
            };
            assert_eq!(answer(Value::Null).await.unwrap(), json!(stopped));
            assert_eq!(
                answer(json!(reset)).await.unwrap(),
                json!(format!("{stopped} {at}"))
            );
        }
    }
}
