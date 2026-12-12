//! Window IPC and paired-host services share one caller-keyed runtime. The same machine
//! setup resolution, profile gate and spawn overlay apply to both research and benchmarks.
use std::collections::BTreeMap;
use std::future::ready;

use serde::Deserialize;
use serde_json::{Value, json};

use super::{benchmark, model_setup};
use crate::server::{Answer, Call, Fault, Registry, Reply, at_once};

pub(super) struct Launch {
    pub(super) bin: String,
    pub(super) env: BTreeMap<String, String>,
}

pub(super) async fn launch() -> Result<Launch, Fault> {
    let bin = crate::tools::ipc::system_omp().await?.bin;
    let env = crate::tools::ipc::omp_own_env().await;
    Ok(Launch { bin, env })
}

#[derive(Deserialize)]
struct Peer {
    caller: String,
}

pub(super) fn window_key(win: i64) -> String {
    format!("window:{win}")
}

fn run_reply(work: impl Future<Output = Result<(Value, bool), Fault>> + Send + 'static) -> Answer {
    Box::pin(async move {
        let (value, not_started) = work.await?;
        Reply::json(&json!({"value":value,"notStarted":not_started}))
    })
}

fn run_benchmark(call: Call) -> Answer {
    #[derive(Deserialize)]
    struct Run {
        caller: String,
        cwd: Option<String>,
        options: Value,
    }
    let p: Run = match call.params() {
        Ok(p) => p,
        Err(error) => return at_once(Err(error)),
    };
    run_reply(benchmark::run_for(
        p.caller,
        p.options,
        ready(Ok(p.cwd)),
        call.scope,
    ))
}

fn run_model_setup(call: Call) -> Answer {
    #[derive(Deserialize)]
    struct Run {
        caller: String,
        request: Value,
    }
    let p: Run = match call.params() {
        Ok(p) => p,
        Err(error) => return at_once(Err(error)),
    };
    run_reply(model_setup::run(p.caller, p.request, call.scope))
}

pub(super) fn register(registry: &mut Registry) {
    registry.add("stats.runBenchmark", run_benchmark);
    registry.add("stats.runModelSetup", run_model_setup);
    registry.add("stats.abortBenchmark", |call| {
        at_once(
            call.params::<Peer>()
                .and_then(|p| Reply::json(&benchmark::abort_for(&p.caller))),
        )
    });
    registry.add("stats.abortModelSetup", |call| {
        at_once(
            call.params::<Peer>()
                .and_then(|p| Reply::json(&model_setup::abort(&p.caller))),
        )
    });
    registry.add("stats.modelSetupStatus", |call| {
        at_once(
            call.params::<Peer>()
                .and_then(|p| Reply::json(&model_setup::status(&p.caller))),
        )
    });
    registry.add("stats.windowClosed", |call| {
        #[derive(Deserialize)]
        struct Closed {
            window: i64,
        }
        at_once(call.params::<Closed>().and_then(|p| {
            let caller = window_key(p.window);
            benchmark::abort_for(&caller);
            model_setup::abort(&caller);
            super::paired_runs::window_closed(p.window);
            Reply::json(&Value::Null)
        }))
    });
}
