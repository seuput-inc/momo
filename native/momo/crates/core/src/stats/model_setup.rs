//! Caller-owned model research. Admission precedes all launch work, so closing a window
//! or dropping a paired device can also stop a job still waiting for its launch facts.
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use momo_base::relock::Relock;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::models::{Activity, Ended, ResearchLaunch};
use crate::server::{Fault, Scope};

use super::runners::{facts, launch};

pub(super) const TIMEOUT_MS: u64 = 10 * 60 * 1000;

struct Live {
    started_at: u64,
    activity: Mutex<Option<Activity>>,
    stop: Scope,
}

static RUNS: LazyLock<Mutex<HashMap<String, Arc<Live>>>> = LazyLock::new(Default::default);

pub(super) fn status(caller: &str) -> Value {
    let runs = RUNS.relock();
    let Some(live) = runs.get(caller) else {
        return json!({"running":false});
    };
    let mut status = json!({"running":true,"startedAt":live.started_at});
    if let Some(activity) = &*live.activity.relock() {
        status["activity"] = json!(activity);
    }
    status
}

pub(super) fn abort(caller: &str) -> bool {
    let runs = RUNS.relock();
    if let Some(live) = runs.get(caller) {
        live.stop.cancel();
        true
    } else {
        false
    }
}

/// Only the original run may free its caller. A cancelled run holds its slot until it ends.
struct Run {
    caller: String,
    live: Arc<Live>,
}

impl Drop for Run {
    fn drop(&mut self) {
        self.live.stop.cancel();
        RUNS.relock().remove(&self.caller);
    }
}

impl Run {
    fn reserve(caller: String, stop: Scope) -> Option<Self> {
        use std::collections::hash_map::Entry;
        let mut runs = RUNS.relock();
        let Entry::Vacant(entry) = runs.entry(caller.clone()) else {
            return None;
        };
        let live = Arc::new(Live {
            started_at: crate::clock::wall_ms(),
            activity: Mutex::default(),
            stop,
        });
        entry.insert(live.clone());
        Some(Self { caller, live })
    }
}

pub(super) fn busy() -> Value {
    json!({"success":false,"code":"model_setup_running","error":"Model research is already running"})
}

fn cancelled() -> Value {
    json!({"success":false,"cancelled":true,"error":"Research cancelled"})
}

/// The desktop and paired-web page contract. The small facts port uses the same shared
/// prompt/parser as the inbound computer-to-computer request.
pub(super) fn run(
    caller: String,
    input: Value,
    stop: Scope,
) -> impl Future<Output = Result<(Value, bool), Fault>> {
    let reserved = Run::reserve(caller, stop);
    async move {
        let Some(run) = reserved else {
            return Ok((busy(), true));
        };
        let prepare = async {
            let launch = match launch("modelSetup").await? {
                Ok(launch) => launch,
                Err(error) => return Ok(Err(json!({"success":false,"error":error}))),
            };
            let prepared = facts("modelPrepare", vec![input]).await?;
            if let Some(failure) = prepared.get("failure") {
                return Ok(Err(failure.clone()));
            }
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Prepared {
                request: Value,
                research_model: String,
                prompt: String,
            }
            let prepared: Prepared = serde_json::from_value(prepared).map_err(Fault::internal)?;
            Ok::<_, Fault>(Ok((launch, prepared)))
        };
        let (launch, prepared) = tokio::select! {
            biased;
            () = run.live.stop.on_cancel() => return Ok((cancelled(),true)),
            prepared = prepare => match prepared? { Ok(launch) => launch, Err(failure) => return Ok((failure,true)) },
        };
        let mut env = launch.env;
        env.insert("PI_NOTIFICATIONS".into(), "off".into());
        let research = ResearchLaunch {
            bin: launch.bin,
            env,
            cwd: std::env::temp_dir(),
            research_model: prepared.research_model,
            prompt: prepared.prompt,
            timeout_ms: TIMEOUT_MS,
        };
        let end = research
            .run(&run.live.stop, |activity| {
                *run.live.activity.relock() = Some(activity.clone());
            })
            .await;
        match end {
            Ok(Ended::Reply { reply }) => {
                let value = facts("modelFinish", vec![prepared.request, Value::String(reply)])
                    .await
                    .unwrap_or_else(|error| json!({"success": false, "error": error.message}));
                Ok((value, false))
            }
            Ok(ended @ Ended::Failed { .. }) => {
                let mut failure = json!(ended);
                failure["success"] = json!(false);
                Ok((failure, false))
            }
            Err(error) if error.code == "cancelled" => Ok((cancelled(), true)),
            Err(error) => Ok((json!({"success":false,"error":error.message}), false)),
        }
    }
}
