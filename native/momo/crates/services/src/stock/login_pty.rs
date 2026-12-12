//! The GitHub sign-in's cursor on a stock PtySession. Only create carries the login environment.
//! Each handle belongs to the helper that created it, through cancellation and worker replacement.
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use momo_base::gh::auth::{LoginPty, install_login_pty};
use momo_base::handle;
use momo_base::relock::Relock;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::watch;

use std::sync::atomic::Ordering;

use super::{NEXT_ID, Placed, place_json, request_in_process, wait};
use crate::server::{Answer, Call, Closing, Events, Fault, Registry, Reply, Scope};

const TIMEOUT: Duration = Duration::from_secs(30);
static HANDLES: LazyLock<Mutex<HashMap<String, Arc<Pty>>>> = LazyLock::new(Default::default);

struct Pty {
    events: Events,
    host: String,
    owner: String,
    id: String,
    offset: tokio::sync::Mutex<u64>,
    closed: watch::Sender<bool>,
}

impl Pty {
    async fn request(&self, operation: Value) -> Result<Value, Fault> {
        request_in_process(
            &self.events,
            &self.host,
            "pty.request",
            &json!({
                "owner": self.owner, "operation": operation,
            }),
            TIMEOUT,
        )
        .await
    }

    async fn read(&self) -> Result<Value, Fault> {
        let mut offset = self.offset.lock().await;
        loop {
            let rows = self
                .request(json!({ "action": "list", "offsets": { &self.id: *offset } }))
                .await?;
            let Some(row) = rows
                .as_array()
                .and_then(|rows| rows.iter().find(|r| r["id"] == self.id))
            else {
                return Ok(exited());
            };
            *offset = row["offset"]
                .as_u64()
                .ok_or_else(|| Fault::internal("Missing PTY offset"))?;
            if row["exited"] == true || row["output"].as_str().is_some_and(|s| !s.is_empty()) {
                let mut chunk = json!({ "data": row["output"], "exited": row["exited"] });
                for key in ["exitCode", "error"] {
                    if let Some(value) = row.get(key) {
                        chunk[key] = value.clone();
                    }
                }
                return Ok(chunk);
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
    }
}

// Starting a fresh worker to dispose a PTY after its worker stopped or failed to start cannot clean it up.
async fn dispose<T>(events: &Events, host: &str, owner: &str, answer: &Result<T, Fault>) {
    if let Err(fault) = answer
        && !matches!(
            fault.code.as_ref(),
            "cancelled" | "stock_failed" | "stock_json" | "stock_timeout"
        )
    {
        return;
    }
    let _ = request_in_process(
        events,
        host,
        "terminal.dispose",
        &json!({"owner":owner}),
        TIMEOUT,
    )
    .await;
}

fn exited() -> Value {
    json!({"data":"", "exited":true})
}

#[derive(Deserialize)]
struct Create {
    host: String,
    spawn: serde_json::Map<String, Value>,
}

#[derive(Deserialize)]
struct Target {
    owner: String,
}

#[derive(Deserialize)]
struct Write {
    owner: String,
    data: String,
}

fn find(owner: &str, events: &Events) -> Option<Arc<Pty>> {
    HANDLES
        .relock()
        .get(owner)
        .filter(|p| p.events.same_output(events))
        .cloned()
}

fn retire(owner: &str, events: &Events) -> Option<Arc<Pty>> {
    let mut handles = HANDLES.relock();
    if !handles.get(owner)?.events.same_output(events) {
        return None;
    }
    let pty = handles.remove(owner)?;
    pty.closed.send_replace(true);
    Some(pty)
}

pub(super) fn forget(matches: impl Fn(&str, &Events) -> bool) {
    HANDLES.relock().retain(|_, pty| {
        if matches(&pty.host, &pty.events) {
            pty.closed.send_replace(true);
            return false;
        }
        true
    });
}

fn control(call: Call, place: impl FnOnce(&Call) -> Result<Option<Placed>, Fault>) -> Answer {
    // Place writes and dispose in wire order, before the server reads the next frame.
    let placed = place(&call);
    Box::pin(async move {
        if let Some(request) = placed? {
            wait(call, request).await?;
        }
        Reply::json(&())
    })
}

async fn create(
    events: Events,
    host: String,
    mut spawn: serde_json::Map<String, Value>,
    scope: Scope,
) -> Result<String, Fault> {
    let owner = format!("github-auth:{}", NEXT_ID.fetch_add(1, Ordering::Relaxed));
    spawn.insert("owner".into(), json!(owner));
    spawn.insert(
        "operation".into(),
        json!({ "action": "create", "cols": 120, "rows": 30 }),
    );
    let rows = request_in_process(
        &events,
        &host,
        "pty.request",
        &Value::Object(spawn),
        TIMEOUT,
    )
    .await;
    let id = rows.as_ref().ok().and_then(|rows| rows[0]["id"].as_str());
    if let Some(id) = id
        && !scope.cancelled()
    {
        let pty = Pty {
            events,
            host,
            owner: owner.clone(),
            id: id.to_owned(),
            offset: Default::default(),
            closed: watch::channel(false).0,
        };
        HANDLES.relock().insert(owner.clone(), Arc::new(pty));
        return Ok(owner);
    }
    // A timed-out create may have reached the worker before its answer was lost.
    dispose(&events, &host, &owner, &rows).await;
    rows?;
    Err(Fault::new("stock_pty", "The stock helper started no PTY"))
}

async fn read(events: &Events, owner: &str, scope: &Scope) -> Result<Value, Fault> {
    let Some(pty) = find(owner, events) else {
        return Ok(exited());
    };
    let mut closed = pty.closed.subscribe();
    let result = tokio::select! {
        biased;
        _ = closed.wait_for(|closed| *closed) => return Ok(exited()),
        () = scope.on_cancel() => Err(Fault::cancelled()),
        result = pty.read() => result,
    };
    if !result.as_ref().is_ok_and(|chunk| chunk["exited"] == false)
        && retire(owner, events).is_some()
    {
        dispose(events, &pty.host, owner, &result).await;
    }
    result
}

fn write(events: &Events, owner: &str, data: &str) -> Result<Option<Placed>, Fault> {
    let Some(pty) = find(owner, events) else {
        return Ok(None);
    };
    place_json(
        events,
        &pty.host,
        "pty.request",
        &json!({"owner":owner,"operation":{"action":"write","id":pty.id,"data":data}}),
        TIMEOUT,
    )
    .map(Some)
}

fn kill(events: &Events, owner: &str) -> Result<Option<Placed>, Fault> {
    let Some(pty) = retire(owner, events) else {
        return Ok(None);
    };
    place_json(
        events,
        &pty.host,
        "terminal.dispose",
        &json!({"owner":owner}),
        TIMEOUT,
    )
    .map(Some)
}

struct Login {
    events: Events,
    owner: String,
}

impl Login {
    // Place before spawning so writes and cancellation cannot overtake each other.
    fn finish(&self, result: Result<Option<Placed>, Fault>) {
        if let Ok(Some(placed)) = result {
            let call = Call {
                params: serde_json::value::to_raw_value(&()).expect("null"),
                bin: None,
                scope: Scope::detached(),
                events: self.events.clone(),
            };
            tokio::spawn(wait(call, placed));
        }
    }
}

impl LoginPty for Login {
    fn read(&self) -> Closing<'_, Result<Value, Fault>> {
        Box::pin(async { read(&self.events, &self.owner, &Scope::detached()).await })
    }
    fn enter(&self) {
        self.finish(write(&self.events, &self.owner, "\r"));
    }
    fn kill(&self) {
        self.finish(kill(&self.events, &self.owner));
    }
}

pub(super) fn register(registry: &mut Registry) {
    install_login_pty(|spawn| {
        Box::pin(async move {
            let (host, events) = super::desktop()
                .ok_or_else(|| Fault::new("stock_pty", "The terminals worker is unavailable"))?;
            let owner = create(events.clone(), host.to_owned(), spawn, Scope::detached()).await?;
            Ok(Arc::new(Login { events, owner }) as Arc<dyn LoginPty>)
        })
    });
    // Test hosts exercise the same cursor and disposal with their own worker.
    handle!(registry, "gh.loginPtyCreate", |call| async move {
        let Create { host, spawn } = call.params()?;
        Reply::json(&create(call.events, host, spawn, call.scope).await?)
    });
    handle!(registry, "gh.loginPtyRead", |call| async move {
        let Target { owner } = call.params()?;
        Reply::json(&read(&call.events, &owner, &call.scope).await?)
    });
    registry.add("gh.loginPtyWrite", |call| {
        control(call, |call| {
            let Write { owner, data } = call.params()?;
            write(&call.events, &owner, &data)
        })
    });
    registry.add("gh.loginPtyKill", |call| {
        control(call, |call| {
            let Target { owner } = call.params()?;
            kill(&call.events, &owner)
        })
    });
}
