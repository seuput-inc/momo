//! Window IPC and paired-host services share one caller-keyed runtime. Main supplies the
//! profile's selected omp and the research contract shared with the renderer.
use std::collections::BTreeMap;
use std::future::ready;

use serde::Deserialize;
use serde_json::{Value, json};

use super::{benchmark, model_setup};
use crate::ipc::port::IpcPort;
use crate::server::{Answer, Call, Fault, Registry, Reply, at_once};

static FACTS: IpcPort = IpcPort::new("stats_unavailable", "Runner launch facts are unavailable");

pub(super) async fn facts(method: &'static str, args: Vec<Value>) -> Result<Value, Fault> {
    Ok(FACTS
        .connected()?
        .ask(method, &json!({"args":args}))
        .await?)
}

#[derive(Deserialize)]
pub(super) struct LaunchFacts {
    pub(super) bin: String,
    pub(super) env: BTreeMap<String, String>,
}

pub(super) async fn launch(kind: &'static str) -> Result<Result<LaunchFacts, String>, Fault> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Resolution {
        Ready(LaunchFacts),
        Missing { error: String },
    }
    let reply = facts("launch", vec![json!(kind)]).await?;
    Ok(
        match serde_json::from_value(reply).map_err(Fault::internal)? {
            Resolution::Ready(launch) => Ok(launch),
            Resolution::Missing { error } => Err(error),
        },
    )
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
        launch("benchmark"),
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
    registry.add("stats.runnerFacts", |call| FACTS.open_call(call));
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
