//! The managed CLI endpoint in the shell-owned desktop. Link still enforces the protocol,
//! token, per-spawn lease and idempotency. Only the last hop to AgentControl is local.
use super::{Ask, Caller, ControlTab, Events, Fault, Push, View, servers, session::Lease};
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
    sync::{Arc, LazyLock, Mutex},
};

static OUTSIDE: LazyLock<Mutex<HashMap<String, Arc<Caller>>>> = LazyLock::new(Default::default);
type Update = (u64, Push, Vec<View>);

// Sequence allocation and insertion are one operation. A task per push could time out
// waiting for a delayed predecessor and leave every later reply behind a permanent gap.
pub(super) struct Queue {
    seq: Mutex<u64>,
    updates: tokio::sync::mpsc::UnboundedSender<Update>,
}

impl Queue {
    pub(super) fn channel() -> (Arc<Self>, tokio::sync::mpsc::UnboundedReceiver<Update>) {
        let (updates, rx) = tokio::sync::mpsc::unbounded_channel();
        (
            Arc::new(Self {
                seq: Mutex::new(0),
                updates,
            }),
            rx,
        )
    }

    pub(super) fn send(&self, push: Push, views: Vec<View>) {
        let mut seq = self.seq.relock();
        *seq += 1;
        let _ = self.updates.send((*seq, push, views));
    }

    pub(super) async fn drain(
        link: std::sync::Weak<super::Link>,
        mut rx: tokio::sync::mpsc::UnboundedReceiver<Update>,
    ) {
        while let Some((seq, push, views)) = rx.recv().await {
            let Some(link) = link.upgrade() else { break };
            link.apply(seq, push, Some(views));
        }
    }
}

/// A transport id is only a label. The sender's authority and the namespace for
/// replay both come from the lease that authenticated this specific request.
#[derive(Clone)]
pub(crate) struct PtcLease {
    lease: Arc<Lease>,
    tab: String,
    session: String,
    parent: String,
}

impl std::fmt::Debug for PtcLease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PtcLease")
            .field("tab", &self.tab)
            .finish_non_exhaustive()
    }
}

impl PtcLease {
    pub(super) fn new(
        lease: Arc<Lease>,
        tab: &ControlTab,
        invocation: Option<String>,
    ) -> Result<Self, super::router::Failure> {
        let Some(session) = tab
            .session_path
            .as_ref()
            .filter(|s| !s.is_empty() && lease.permits_local_tool(tab))
        else {
            return Err(super::router::Failure {
                code: "unauthorized",
                message: service::TAB_GONE.into(),
            });
        };
        // A leased CLI can also submit a plan directly, without an MCP transport id.
        let invocation = match invocation {
            Some(id) => id,
            None => {
                let mut nonce = [0; 16];
                crate::sys::random(&mut nonce).map_err(|_| super::router::Failure {
                    code: "unavailable",
                    message: "Could not allocate a plan id.".into(),
                })?;
                crate::hex(&nonce)
            }
        };
        Ok(Self {
            parent: lease.ptc_parent(tab, &invocation),
            lease,
            tab: tab.tab_id.clone(),
            session: session.clone(),
        })
    }

    pub(crate) fn permits(&self, tab: &ControlTab) -> bool {
        self.tab == tab.tab_id
            && tab.session_path.as_ref() == Some(&self.session)
            && self.lease.permits_local_tool(tab)
    }

    fn call(&self) -> service::CallId {
        service::CallId {
            id: self.parent.clone(),
            resent: false,
            // The leased CLI has no host-bot message provenance on ordinary opens.
            local_session: None,
        }
    }
}

tokio::task_local! {
    pub(super) static PTC_REQUEST: Option<PtcLease>;
}

/// The socket can disappear while its plan is still executing. Recheck the
/// adapter generation even after the socket's own revocation watch has ended.
pub(crate) fn ptc_lease() -> Option<PtcLease> {
    PTC_REQUEST.try_with(Clone::clone).ok().flatten()
}

pub fn outside() -> Value {
    Value::Object(
        OUTSIDE
            .relock()
            .iter()
            .map(|(id, c)| (id.clone(), json!({"cwd":c.cwd,"title":c.title})))
            .collect(),
    )
}

pub async fn start(events: &Events, profile: &Path, runtime: &tokio::runtime::Handle) {
    if let Err(err) = open(events, profile, runtime).await {
        *super::START_FAILURE.relock() = Some(err.message.clone());
        eprintln!("momo-core: control socket: {}", err.message);
    }
}

async fn open(
    events: &Events,
    profile: &Path,
    runtime: &tokio::runtime::Handle,
) -> Result<(), Fault> {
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
        Some(runtime),
    )
    .await?;
    Ok(())
}

fn push(push: Push) {
    let Some(queue) = servers().get(&PORT).and_then(|s| s.queue.clone()) else {
        return;
    };
    publish(&queue, push);
}

fn publish(queue: &Queue, push: Push) {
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
    queue.send(push, views);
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

pub(super) fn dispatch(queue: Arc<Queue>, ask: Ask) {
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
            tokio::spawn(async move {
                if let Ok(ctl) = service::instance(PORT) {
                    let _ = ctl.host.fresh().await;
                }
                publish(&queue, Push::Views)
            });
            return;
        }
    };
    if caller.local_session.is_none() {
        OUTSIDE.relock().insert(caller.id.clone(), caller.clone());
    }
    let began = Some(*queue.seq.relock());
    let ptc = ptc_lease();
    tokio::spawn(async move {
        let result = PTC_REQUEST
            .scope(ptc, run(&caller, ask))
            .await
            .and_then(|v| to_raw_value(&v).map_err(|e| e.to_string()));
        publish(
            &queue,
            Push::Reply {
                call,
                result,
                began,
            },
        );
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
            let tool = text(&tool)?;
            let call = if tool == "momo_ptc" {
                let request =
                    ptc_lease().ok_or("momo_ptc requires an authenticated Momo session.")?;
                if !state
                    .tabs
                    .iter()
                    .any(|t| t.tab_id == *id && request.permits(t))
                {
                    return Err(service::TAB_GONE.into());
                }
                Some(request.call())
            } else {
                None
            };
            let outcome = ctl.run(id, &tool, args, call).await;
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

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::agent::BackendId;
    use crate::control::session::{ENV, Epoch, RESTART_ENV, issue_for_lane};
    use std::collections::BTreeMap;

    fn issue(epoch: &Arc<Epoch>) -> (Arc<Lease>, Arc<Lease>) {
        let mut env = BTreeMap::new();
        issue_for_lane("lane", BackendId::Omp, 1, epoch, true, &mut env).unwrap();
        (
            Lease::lookup(&env[ENV]).unwrap(),
            Lease::lookup(&env[RESTART_ENV]).unwrap(),
        )
    }

    pub(crate) async fn with_ptc_lease<T>(
        owner: &ControlTab,
        epoch: &Arc<Epoch>,
        call: impl Future<Output = T>,
    ) -> T {
        let lease = PtcLease::new(issue(epoch).0, owner, Some("1".into())).unwrap();
        PTC_REQUEST.scope(Some(lease), call).await
    }

    #[tokio::test]
    async fn ptc_parent_is_bound_to_the_lease_and_revocation_reaches_delayed_work() {
        let epoch = Arc::new(Epoch::new(1));
        let owner: ControlTab = serde_json::from_value(json!({
            "tabId":"t", "sessionPath":"chat", "laneTab":"lane", "status":"running"
        }))
        .unwrap();
        let (lease, restart) = issue(&epoch);
        let plan = |lease, id: &str| PtcLease::new(lease, &owner, Some(id.into()));
        assert!(plan(restart, "1").is_err());
        let request = plan(lease.clone(), "1").unwrap();
        let call = request.call();
        assert!(call.local_session.is_none());
        assert_eq!(plan(lease.clone(), "1").unwrap().call().id, call.id);
        assert_ne!(plan(lease.clone(), "2").unwrap().call().id, call.id);
        assert_ne!(plan(issue(&epoch).0, "1").unwrap().call().id, call.id);
        assert!(ptc_lease().is_none());
        let delayed = PTC_REQUEST
            .scope(Some(request), async { ptc_lease().unwrap() })
            .await;
        assert!(ptc_lease().is_none());
        assert!(delayed.permits(&owner));
        let mut other = owner.clone();
        other.session_path = Some("another".into());
        assert!(!delayed.permits(&other));
        other = owner.clone();
        other.lane_tab = Some("another".into());
        assert!(!delayed.permits(&other));
        epoch.send_replace(2);
        assert!(!delayed.permits(&owner));
        assert!(plan(lease, "1").is_err());
    }
}
