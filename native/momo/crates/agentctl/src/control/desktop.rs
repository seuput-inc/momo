//! The managed CLI endpoint in the shell-owned desktop. Link still enforces the protocol,
//! token, per-spawn lease and idempotency. Only the last hop to AgentControl is local.
use super::{Ask, Caller, Events, Fault, Push, View, servers};
use crate::agentctl::{
    runtime,
    service::{self, desktop::PORT},
};
use crate::relock::Relock;
use crate::server::{Call, Scope};
use serde_json::{Value, json, value::to_raw_value};
use std::{
    collections::HashMap,
    path::Path,
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

static OUTSIDE: LazyLock<Mutex<HashMap<String, Arc<Caller>>>> = LazyLock::new(Default::default);
static SEQ: AtomicU64 = AtomicU64::new(0);

pub fn outside() -> Value {
    Value::Object(
        OUTSIDE
            .relock()
            .iter()
            .map(|(id, c)| (id.clone(), json!({"cwd":c.cwd,"title":c.title})))
            .collect(),
    )
}

pub async fn start(events: &Events, profile: &Path) {
    if let Err(err) = open(events, profile).await {
        *super::START_FAILURE.relock() = Some(err.message.clone());
        eprintln!("momo-core: control socket: {}", err.message);
    }
}

async fn open(events: &Events, profile: &Path) -> Result<(), Fault> {
    #[cfg(target_os = "macos")]
    let uid = Some(crate::sys::own_uid());
    #[cfg(all(unix, not(target_os = "macos")))]
    let uid = {
        use std::os::unix::fs::MetadataExt;
        Some(std::fs::metadata("/proc/self").map_err(Fault::io)?.uid())
    };
    #[cfg(windows)]
    let uid: Option<u32> = None;
    let endpoint = super::launch::endpoint(&profile.to_string_lossy(), cfg!(windows), uid)?;
    let mut bytes = [0; 8];
    crate::sys::random(&mut bytes).map_err(Fault::io)?;
    let options = json!({"server":PORT,"endpoint":endpoint,"pid":std::process::id(),"uid":uid,
        "home":std::env::home_dir().unwrap_or_else(crate::paths::momo_home),"incarnation":u64::from_le_bytes(bytes)});
    let call = Call {
        events: events.clone(),
        params: to_raw_value(&options).map_err(Fault::internal)?,
        scope: Scope::detached(),
        bin: None,
    };
    super::start(
        call,
        serde_json::from_value(options).map_err(Fault::internal)?,
        Some(dispatch),
    )
    .await?;
    Ok(())
}

fn push(push: Push) {
    let Some(link) = servers().get(&PORT).map(|s| s.link.clone()) else {
        return;
    };
    let Ok(control) = service::instance(PORT) else {
        return;
    };
    let views = control
        .host
        .state()
        .tabs
        .iter()
        .filter(|t| !t.hidden)
        .cloned()
        .map(View::from)
        .collect();
    let seq = SEQ.fetch_add(1, Ordering::SeqCst) + 1;
    tokio::spawn(async move {
        let _ = link.push(seq, push, Some(views)).await;
    });
}

pub fn activity(value: &Value) {
    if value["type"] != "askHeld"
        && let Ok(mut a) = serde_json::from_value::<super::Activity>(value.clone())
    {
        a.stop_reason = value["outcome"]["stopReason"].as_str().map(String::from);
        push(Push::Activity(a));
    }
}

pub fn mail(to: String, text: String) {
    push(Push::Mail { to, text });
}

fn dispatch(ask: Ask) {
    let (call, caller) = match &ask {
        Ask::Run { call, caller, .. }
        | Ask::Lookup { call, caller, .. }
        | Ask::Resolve { call, caller, .. }
        | Ask::Terminals { call, caller, .. } => (*call, caller.clone()),
        Ask::Release { caller } => {
            OUTSIDE.relock().remove(&caller.id);
            return;
        }
        Ask::Watch { on: false } => return,
        Ask::Poll | Ask::Watch { on: true } => {
            tokio::spawn(async {
                if let Ok(ctl) = service::instance(PORT) {
                    let _ = ctl.host.fresh().await;
                }
                push(Push::Views)
            });
            return;
        }
    };
    if caller.local_session.is_none() {
        OUTSIDE.relock().insert(caller.id.clone(), caller.clone());
    }
    let began = Some(SEQ.load(Ordering::SeqCst));
    tokio::spawn(async move {
        let result = run(&caller, ask)
            .await
            .and_then(|v| to_raw_value(&v).map_err(|e| e.to_string()));
        push(Push::Reply {
            call,
            result,
            began,
        });
    });
}

async fn run(caller: &Caller, ask: Ask) -> Result<Value, String> {
    let ctl = service::instance(PORT).map_err(|e| e.message)?;
    let state = ctl.host.fresh().await.map_err(|e| e.message())?;
    let id = &caller.id;
    if let Some(session) = &caller.local_session
        && !state.tabs.iter().any(|t| {
            t.tab_id == *id
                && t.device.is_none()
                && !t.viewing
                && t.status.is_up()
                && t.session_path.as_ref() == Some(session)
        })
    {
        return Err(service::TAB_GONE.into());
    }
    let text = |value: &serde_json::value::RawValue| {
        serde_json::from_str::<String>(value.get()).map_err(|e| e.to_string())
    };
    match ask {
        Ask::Run { tool, args, .. } => {
            let args = args
                .map(|v| serde_json::from_str(v.get()))
                .transpose()
                .map_err(|e| e.to_string())?
                .unwrap_or_else(|| json!({}));
            let outcome = ctl.run(id, &text(&tool)?, args, None).await;
            if let Ok(runtime) = runtime::runtime_of(PORT) {
                runtime.sweep_soon(id);
                runtime.push_review(id);
            }
            Ok(json!(outcome))
        }
        Ask::Terminals { query, .. } => {
            if !state.enabled {
                return Err(service::TURNED_OFF.into());
            }
            let query = serde_json::from_str(query.get()).map_err(|e| e.to_string())?;
            terminals(&state, query).await.map_err(|e| e.message)
        }
        Ask::Lookup { name, .. } => ctl
            .lookup_target(id, name.as_deref().map(text).transpose()?.as_deref())
            .await
            .map_err(|e| e.message()),
        Ask::Resolve { name, .. } => ctl
            .open_target(id, &text(&name)?)
            .await
            .map(|view| json!(view))
            .map_err(|e| e.message()),
        _ => Err("The requested control operation is unavailable".into()),
    }
}

// The stock terminal worker has one scrollback for each owner. Only request snapshots
// of a still-bound local owner visible to this caller, never create a terminal here.
async fn terminals(state: &service::host::HostState, query: Value) -> Result<Value, Fault> {
    let (host, events) = crate::stock::desktop()
        .ok_or_else(|| Fault::new("terminal_unavailable", "Terminal service is not connected"))?;
    let mut rows = Vec::new();
    let offsets = query.get("offsets").cloned().unwrap_or_else(|| json!({}));
    for owner in momo_services::terminal::local().owners() {
        let Some((win, id)) = owner.split_once(':') else {
            continue;
        };
        if query["tab"].as_str().is_some_and(|wanted| wanted != id)
            || state.window_of.get(id).is_none_or(|w| w != win)
        {
            continue;
        }
        let Some(tab) = state
            .tabs
            .iter()
            .find(|t| t.tab_id == id && !t.hidden && !t.viewing && t.device.is_none())
        else {
            continue;
        };
        let list = crate::stock::request_in_process(
            &events,
            host,
            "terminal.request",
            &json!({
                "owner":owner,"cwd":tab.cwd,"operation":{"action":"list","offsets":offsets}
            }),
            std::time::Duration::from_secs(30),
        )
        .await?;
        for row in list.as_array().into_iter().flatten() {
            rows.push(json!({"terminal":row["id"],"tab":id,"sessionTitle":tab.title,
                "name":row["title"],"shell":row["shell"],"exited":row["exited"],"exitCode":row["exitCode"],
                "error":row["error"],"incarnation":row["incarnation"],"offset":row["offset"],
                "output":row["output"].as_str().unwrap_or_default(),"gap":row["gap"]==true}));
        }
    }
    Ok(json!({"host":host,"terminals":rows}))
}
