//! The desktop service uses the same prefs store, Bun lookup and supervisor as the
//! other core services. Those live above momo-services in the crate graph.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use serde::Deserialize;
use serde_json::Value;

use super::{Boxed, Failure, Fault};
use crate::upkeep::model::OmpLaunch;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Desktop {
    pub prefs_file: String,
    pub agent_dir: String,
    pub isolated_launcher: Option<String>,
}

pub struct Command {
    pub bin: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub home: String,
    pub isolated: bool,
    pub isolated_launcher: Option<String>,
}

pub struct Natives {
    pub pref: fn(&str, &str) -> Result<Option<Value>, Fault>,
    pub set_pref: fn(&str, &str, Value) -> Result<(), Fault>,
    pub system_omp: fn() -> Boxed<'static, Result<String, Fault>>,
    pub find_bun: fn() -> Boxed<'static, bool>,
    pub spawn_env: fn() -> Boxed<'static, BTreeMap<String, String>>,
    pub run: fn(Command) -> Boxed<'static, Result<Value, String>>,
}

static NATIVES: OnceLock<Natives> = OnceLock::new();

pub fn install(natives: Natives) {
    let _ = NATIVES.set(natives);
}

pub(super) fn get() -> Result<&'static Natives, Failure> {
    NATIVES
        .get()
        .ok_or_else(|| Failure::step("Memory's desktop services are not installed"))
}

/// Both creditSpendRun variants arrive once, so a new preference takes effect
/// even for an already scheduled pass. Never start an unguarded model call.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ModelSettings {
    prefs_file: String,
    allow: CreditRun,
    deny: CreditRun,
}

#[derive(Clone, Deserialize)]
struct CreditRun {
    args: Vec<String>,
    env: BTreeMap<String, String>,
}

impl ModelSettings {
    fn natives(&self) -> Result<&'static Natives, Fault> {
        get().map_err(|error| Fault::new("memory_main", error.message()))
    }

    pub(crate) fn judge_enabled(&self) -> Result<bool, Fault> {
        Ok((self.natives()?.pref)(&self.prefs_file, "judgeAssist")? != Some(Value::Bool(false)))
    }

    pub(crate) async fn launch(&self) -> Result<OmpLaunch, Fault> {
        let native = self.natives()?;
        let bin = (native.system_omp)().await?;
        let credit = (native.pref)(&self.prefs_file, "creditSpend")?;
        Ok(self.launch_with(bin, crate::stock::desktop_env(), credit))
    }

    fn launch_with(
        &self,
        bin: String,
        mut env: BTreeMap<String, String>,
        credit: Option<Value>,
    ) -> OmpLaunch {
        let run = if credit == Some(Value::Bool(true)) {
            &self.allow
        } else {
            &self.deny
        };
        env.extend(run.env.clone());
        OmpLaunch {
            bin,
            env,
            args: run.args.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ModelSettings;
    use serde_json::json;
    use std::collections::BTreeMap;

    #[test]
    fn desktop_models_keep_the_credit_guard_and_only_opt_in_on_true() {
        let models: ModelSettings = serde_json::from_value(json!({
            "prefsFile": "prefs.json",
            "allow": {"args":["-e","credit-spend-run.ts"],"env":{"MOMO_CREDIT_SPEND":"1"}},
            "deny": {"args":["-e","credit-spend-run.ts"],"env":{"MOMO_CREDIT_SPEND":"0"}}
        }))
        .unwrap();
        for (value, expected) in [
            (Some(json!(true)), "1"),
            (Some(json!(false)), "0"),
            (Some(json!("true")), "0"),
            (None, "0"),
        ] {
            let env = BTreeMap::from([
                ("PATH".into(), "/desktop".into()),
                ("MOMO_CREDIT_SPEND".into(), "1".into()),
            ]);
            let launch = models.launch_with("omp".into(), env, value);
            assert_eq!(launch.args, ["-e", "credit-spend-run.ts"]);
            assert_eq!(launch.env["MOMO_CREDIT_SPEND"], expected);
            assert_eq!(launch.env["PATH"], "/desktop");
        }
    }
}
