//! Each live non-omp tab holds its folder's clock. Only one holder drives it. Another tab taking
//! over the clock inherits the next tick, including when the first one's stock host was unavailable.
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use momo_base::ports::Port;
use momo_base::relock::Relock;
use serde::Deserialize;
use serde_json::json;
use tokio::time::{Interval, MissedTickBehavior};

use super::request_in_process;
use crate::server::{Answer, Call, Fault, Reply, at_once};

type Folder = (u64, String);
struct FolderClock {
    ticks: Arc<tokio::sync::Mutex<Interval>>,
    ports: Vec<Arc<Port<()>>>,
}

static CLOCKS: LazyLock<Mutex<HashMap<Folder, FolderClock>>> = LazyLock::new(Default::default);

impl FolderClock {
    fn prune(&mut self) -> bool {
        self.ports.retain(|p| !p.is_closed());
        self.ports.is_empty()
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Params {
    cwd: String,
    client: u64,
    port: u64,
    every_ms: Option<u64>,
}

pub(super) fn open(call: Call) -> Answer {
    let setup = || -> Result<_, Fault> {
        let p: Params = call.params()?;
        let port = Port::open(&call.events, p.port, ())?;
        let key = (p.client, p.cwd);
        let mut clocks = CLOCKS.relock();
        // A close just before this open already closed its port, even if its task has not resumed yet.
        if clocks.get_mut(&key).is_some_and(FolderClock::prune) {
            clocks.remove(&key);
        }
        let group = clocks.entry(key.clone()).or_insert_with(|| {
            // Inside stock's five-minute refresh lead. interval's first tick is immediate.
            let mut ticks =
                tokio::time::interval(Duration::from_millis(p.every_ms.unwrap_or(240_000).max(1)));
            ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
            FolderClock {
                ticks: Arc::new(tokio::sync::Mutex::new(ticks)),
                ports: Vec::new(),
            }
        });
        group.ports.push(port.clone());
        Ok((port, key, group.ticks.clone()))
    };
    // Open before returning: a close already in the input stream must find its port.
    let (port, key, ticks) = match setup() {
        Ok(open) => open,
        Err(fault) => return at_once(Err(fault)),
    };
    Box::pin(async move {
        let passes = async {
            let mut clock = ticks.lock().await;
            loop {
                clock.tick().await;
                if let Ok(Some(host)) = port.ask::<Option<String>, _>("host", &()).await {
                    let events = call.events.clone();
                    let params = json!({ "cwd": key.1 });
                    // A release ends future passes; stock may finish a refresh it already started.
                    tokio::spawn(async move {
                        let _ = request_in_process(
                            &events,
                            &host,
                            "mcp.refresh",
                            &params,
                            Duration::from_secs(60),
                        )
                        .await;
                    });
                }
            }
        };
        tokio::select! {
            biased;
            () = port.until_closed() => {},
            () = call.scope.on_cancel() => {},
            () = passes => {},
        }
        port.close();
        let mut clocks = CLOCKS.relock();
        if clocks.get_mut(&key).is_some_and(FolderClock::prune) {
            clocks.remove(&key);
        }
        Reply::json(&())
    })
}
