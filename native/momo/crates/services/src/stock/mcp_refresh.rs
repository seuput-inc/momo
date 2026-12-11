//! Live non-omp tabs in one folder share an interval. A replacement host is resolved at each tick.
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::time::Duration;

use momo_base::relock::Relock;
use serde::Deserialize;
use serde_json::json;
use tokio::time::{Interval, MissedTickBehavior};

use super::{host, request_in_process};
use crate::server::{Answer, Call, Reply, Scope, at_once};

type Folder = (u64, String);
type Clock = tokio::sync::Mutex<Interval>;
struct FolderClock {
    ticks: Arc<Clock>,
    holders: Vec<Weak<Scope>>,
}

impl FolderClock {
    fn prune(&mut self) -> bool {
        self.holders
            .retain(|hold| hold.upgrade().is_some_and(|scope| !scope.cancelled()));
        self.holders.is_empty()
    }
}

static CLOCKS: LazyLock<Mutex<HashMap<Folder, FolderClock>>> = LazyLock::new(Default::default);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Params {
    cwd: String,
    client: u64,
    every_ms: Option<u64>,
}

pub(super) fn open(call: Call) -> Answer {
    let p: Params = match call.params() {
        Ok(params) => params,
        Err(fault) => return at_once(Err(fault)),
    };
    let key = (p.client, p.cwd);
    let hold = Arc::new(call.scope);
    let ticks = {
        let mut clocks = CLOCKS.relock();
        if clocks.get_mut(&key).is_some_and(FolderClock::prune) {
            clocks.remove(&key);
        }
        let group = clocks.entry(key.clone()).or_insert_with(|| {
            let mut ticks =
                tokio::time::interval(Duration::from_millis(p.every_ms.unwrap_or(240_000).max(1)));
            ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
            FolderClock {
                ticks: Arc::new(tokio::sync::Mutex::new(ticks)),
                holders: Vec::new(),
            }
        });
        group.holders.push(Arc::downgrade(&hold));
        group.ticks.clone()
    };
    Box::pin(async move {
        let passes = async {
            let mut clock = ticks.lock().await;
            loop {
                clock.tick().await;
                let events = call.events.clone();
                let params = json!({ "cwd": key.1 });
                // A release ends future passes; stock may finish one it already started.
                tokio::spawn(async move {
                    let _ = request_in_process(
                        &events,
                        host::DESKTOP,
                        "mcp.refresh",
                        &params,
                        Duration::from_secs(60),
                    )
                    .await;
                });
            }
        };
        tokio::select! {
            biased;
            () = hold.on_cancel() => {},
            () = passes => {},
        }
        let mut clocks = CLOCKS.relock();
        if clocks.get_mut(&key).is_some_and(FolderClock::prune) {
            clocks.remove(&key);
        }
        Reply::json(&())
    })
}
