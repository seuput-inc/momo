//! This computer's account-rotation setting (prefs `accountRotation`, Settings › Models & accounts) as the core
//! applies it (was the rules in `src/main/account-rotation.ts` and main's `onModeChange`): what a stored value means,
//! and keeping `orchestration.json`'s `rotationStrategy` on the same mode. The live omps get it from the pool
//! (`momo-core` `pool/rotation.rs`, gui-bridge `account_rotation_set`).

use serde_json::Value;

use super::{AccountRegistry, RotationStrategy};

impl RotationStrategy {
    /// The modes a writer stores, as Settings and `momo_app`'s `settings.rotation` offer them
    /// (`src/shared/account-rotation.ts` `ACCOUNT_ROTATION_MODES`).
    pub const MODES: [&'static str; 2] = ["quota", "drain"];

    /// A written value: a mode, or legacy `"even"` (stored as `drain`). Anything else is refused (`None`). `prefs:set`
    /// and the bridge's `account_rotation_set` take this, for older pages and undos of a value stored before the
    /// rename.
    pub fn from_written(value: &Value) -> Option<RotationStrategy> {
        match value.as_str()? {
            "quota" => Some(RotationStrategy::Quota),
            "drain" | "even" => Some(RotationStrategy::Drain),
            _ => None,
        }
    }

    /// Exactly one of `MODES`, never the legacy alias: what `account-rotation:set` takes and what `prefs:set` checks
    /// once it has stored `"even"` as `"drain"`.
    pub fn from_mode(value: &Value) -> Option<RotationStrategy> {
        RotationStrategy::from_written(value).filter(|mode| value.as_str() == Some(mode.as_str()))
    }

    /// The mode as the pref, `MOMO_ACCOUNT_ROTATION` and the bridge's `account_rotation_set` spell it.
    pub fn as_str(self) -> &'static str {
        match self {
            RotationStrategy::Quota => "quota",
            RotationStrategy::Drain => "drain",
        }
    }

    /// A stored pref (`src/shared/account-rotation.ts` `parseAccountRotationPref`): legacy `"even"` is `drain`, a
    /// missing or unknown value `quota`.
    pub fn from_pref(value: Option<&Value>) -> RotationStrategy {
        value
            .and_then(RotationStrategy::from_written)
            .unwrap_or(RotationStrategy::Quota)
    }
}

/// Make the orchestration config's `rotationStrategy` the setting's `mode`, with automatic rotation on. `Ok(false)`:
/// it already was, nothing is written and nobody is told. A change is written against the revision it was read at
/// and announced to main (`orchestration.changed`), whose mirror then follows.
pub fn sync_orchestration(reg: &AccountRegistry, mode: RotationStrategy) -> Result<bool, String> {
    let current = reg.orchestration_get()?;
    if current.config.rotation_strategy == mode && current.config.rotate_on_usage_limit {
        return Ok(false);
    }
    let mut config = current.config;
    config.rotation_strategy = mode;
    config.rotate_on_usage_limit = true;
    let answer = reg.orchestration_update_checked(config, Some(current.revision));
    if !answer.ok {
        return Err(answer
            .error
            .unwrap_or_else(|| "orchestration update refused".to_owned()));
    }
    super::ipc::notify_orchestration_changed(reg);
    Ok(true)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_stored_pref_reads_as_its_mode_and_legacy_even_as_drain() {
        let read = |value: Value| RotationStrategy::from_pref(Some(&value));
        assert_eq!(read(json!("quota")), RotationStrategy::Quota);
        assert_eq!(read(json!("drain")), RotationStrategy::Drain);
        assert_eq!(read(json!("even")), RotationStrategy::Drain);
        assert_eq!(read(json!("other")), RotationStrategy::Quota);
        assert_eq!(read(json!(true)), RotationStrategy::Quota);
        assert_eq!(RotationStrategy::from_pref(None), RotationStrategy::Quota);
        assert_eq!(RotationStrategy::Drain.as_str(), "drain");
        assert_eq!(RotationStrategy::Quota.as_str(), "quota");
    }

    #[test]
    fn a_written_value_is_a_mode_or_legacy_even_and_every_offered_mode_stores_as_itself() {
        let written = |value: Value| RotationStrategy::from_written(&value);
        assert_eq!(written(json!("quota")), Some(RotationStrategy::Quota));
        assert_eq!(written(json!("drain")), Some(RotationStrategy::Drain));
        assert_eq!(written(json!("even")), Some(RotationStrategy::Drain));
        for refused in [
            json!("other"),
            json!(""),
            json!("Quota"),
            json!(true),
            Value::Null,
        ] {
            assert_eq!(written(refused.clone()), None, "{refused}");
        }
        assert_eq!(RotationStrategy::MODES, ["quota", "drain"]);
        for mode in RotationStrategy::MODES {
            assert_eq!(
                written(json!(mode)).map(RotationStrategy::as_str),
                Some(mode)
            );
            assert_eq!(
                RotationStrategy::from_mode(&json!(mode)).map(RotationStrategy::as_str),
                Some(mode)
            );
        }
        // The strict form refuses the alias as it refuses anything else.
        for refused in [json!("even"), json!("other"), json!(true), Value::Null] {
            assert_eq!(RotationStrategy::from_mode(&refused), None, "{refused}");
        }
    }

    #[test]
    fn the_orchestration_follows_the_mode_once_and_then_stays() {
        let dir = tempfile::tempdir().unwrap();
        let reg = AccountRegistry::new(dir.path());
        let before = reg.orchestration_get().unwrap();
        assert_eq!(before.config.rotation_strategy, RotationStrategy::Quota);

        assert_eq!(sync_orchestration(&reg, RotationStrategy::Drain), Ok(true));
        let after = reg.orchestration_get().unwrap();
        assert_eq!(after.config.rotation_strategy, RotationStrategy::Drain);
        assert!(after.config.rotate_on_usage_limit);
        assert_eq!(after.revision, before.revision + 1);

        // The same mode again writes nothing: no new revision for main to mirror.
        assert_eq!(sync_orchestration(&reg, RotationStrategy::Drain), Ok(false));
        assert_eq!(reg.orchestration_get().unwrap().revision, after.revision);
    }
}
