//! A run requested on another computer belongs to its window until the host answers.
//! Closing it while resolving its workspace prevents dispatch; closing it later asks the same host to stop.
use momo_base::relock::Relock;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use tokio::sync::{mpsc, oneshot};

use super::{benchmark, model_setup};
use crate::ipc::{Handled, IpcContext};
use crate::remote::devices::host_call;
use crate::server::Fault;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Kind {
    Bench,
    Model,
}

impl Kind {
    fn run(self) -> &'static str {
        match self {
            Self::Bench => "host.bench.run",
            Self::Model => "host.modelSetup.run",
        }
    }
    fn abort(self) -> &'static str {
        match self {
            Self::Bench => "host.bench.abort",
            Self::Model => "host.modelSetup.abort",
        }
    }
    fn timeout(self) -> u64 {
        match self {
            Self::Bench => benchmark::TIMEOUT_MS,
            Self::Model => model_setup::TIMEOUT_MS,
        }
    }
    fn cancelled(self) -> Value {
        match self {
            Self::Bench => json!({"success":false,"error":"Benchmark cancelled"}),
            Self::Model => json!({"success":false,"cancelled":true,"error":"Research cancelled"}),
        }
    }
}

type Stop = oneshot::Sender<Result<Value, Fault>>;
struct Run {
    window: i64,
    stop: mpsc::UnboundedSender<Stop>,
}
// The host admits one run of each kind per device. A second window must not acquire the first one's close hook.
static RUNS: LazyLock<Mutex<HashMap<(String, Kind), Run>>> = LazyLock::new(Default::default);
struct Reservation(String, Kind);
impl Drop for Reservation {
    fn drop(&mut self) {
        RUNS.relock().remove(&(self.0.clone(), self.1));
    }
}

pub(super) fn window_closed(window: i64) {
    for run in RUNS.relock().values().filter(|run| run.window == window) {
        let _ = run.stop.send(oneshot::channel().0);
    }
}

pub(super) fn abort(device: String, kind: Kind) -> Handled {
    let pending = RUNS.relock().get(&(device.clone(), kind)).and_then(|run| {
        let (answer, pending) = oneshot::channel();
        run.stop.send(answer).ok().map(|()| pending)
    });
    Box::pin(async move {
        if let Some(pending) = pending {
            return pending.await.unwrap_or(Ok(json!(false))).map(Some);
        }
        host_call::page_request(&device, kind.abort(), json!({}), None)
            .await
            .map(Some)
    })
}

// An invalid positive window from a paired connection must not select a native window (as in ipc::fs::workspace).
pub(super) fn window(ctx: &IpcContext) -> Option<i64> {
    ctx.caller.window.filter(|win| {
        *win != 0
            && (*win < 0 || ctx.caller.conn_id.is_none() || ctx.caller.native_window == Some(false))
    })
}

async fn params(win: Option<i64>, device: &str, kind: Kind, input: Value) -> Result<Value, Fault> {
    if kind == Kind::Model {
        return Ok(json!({"request":input}));
    }
    let mut params = json!({"options":input});
    if let Some(win) = win {
        let tabs = crate::pool::ipc_tabs_for_window(None, win).await?;
        // A window being restored can show its first tab before an active id is set.
        if let Some(tab) = tabs
            .as_array()
            .and_then(|tabs| {
                tabs.iter()
                    .find(|t| t["active"] == true)
                    .or_else(|| tabs.first())
            })
            .filter(|t| t["device"] == device)
        {
            params["rtab"] = tab["tabId"].clone();
            params["cwd"] = tab["cwd"].clone();
        }
    }
    Ok(params)
}

pub(super) fn run(ctx: IpcContext, device: String, kind: Kind, input: Value) -> Handled {
    let (stop, mut stops) = mpsc::unbounded_channel();
    let win = window(&ctx);
    {
        use std::collections::hash_map::Entry;
        let mut runs = RUNS.relock();
        let Entry::Vacant(entry) = runs.entry((device.clone(), kind)) else {
            let busy = match kind {
                Kind::Bench => benchmark::busy(),
                Kind::Model => model_setup::busy(),
            };
            return Box::pin(async move { Ok(Some(busy)) });
        };
        entry.insert(Run {
            window: ctx.caller.window.unwrap_or(0),
            stop,
        });
    }
    let reservation = Reservation(device.clone(), kind);
    Box::pin(async move {
        let _held = reservation;
        let params = tokio::select! {
            biased;
            Some(answer) = stops.recv() => {
                let _ = answer.send(Ok(json!(true)));
                return Ok(Some(kind.cancelled()));
            }
            params = params(win, &device, kind, input) => params?,
        };
        let request =
            host_call::page_request(&device, kind.run(), params, Some(kind.timeout() + 5_000));
        tokio::pin!(request);
        loop {
            tokio::select! {
                biased;
                reply = &mut request => {
                    let value = reply.unwrap_or_else(|error| {
                        let mut value = json!({"success": false, "error": error.message});
                        if error.code != "port_error" {
                            value["code"] = json!(error.code);
                        }
                        value
                    });
                    return Ok(Some(value));
                }
                Some(answer) = stops.recv() => {
                    let reply = host_call::page_request(&device, kind.abort(), json!({}), None).await;
                    let _ = answer.send(reply);
                }
            }
        }
    })
}
