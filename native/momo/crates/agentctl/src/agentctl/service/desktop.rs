//! Local control service, including the same journals, runtime and tool list as agentControl.open.
//! Port retains the authenticated desktop lifetime and ordered snapshots. No method leaves the core.
use super::{HostState, OpenParams};
use crate::ports::{Port, PortError};
use crate::server::{Events, Fault};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{
    Value, json,
    value::{RawValue, to_raw_value},
};
use std::{
    future::Future,
    ops::Deref,
    path::Path,
    pin::Pin,
    sync::{Arc, LazyLock, OnceLock},
};

#[path = "desktop_args.rs"]
pub(super) mod args;

pub const PORT: u64 = u64::MAX - 1;
pub type Response = Pin<Box<dyn Future<Output = Result<Value, Fault>> + Send>>;
pub type Invoke = fn(&str, Value) -> Response;

static TOOLS: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("desktop_tools.json")).expect("control catalog")
});

pub fn host_tools(enabled: bool) -> Value {
    let mut tools = TOOLS["guiTools"].as_array().expect("GUI tools").clone();
    if enabled {
        tools.extend_from_slice(TOOLS["hostTools"].as_array().expect("control tools"));
    }
    Value::Array(tools)
}

/// Commit the same single-use worker reservation checked by agentControl.acceptItemOpen.
pub fn accept_item(caller: &str, effect: Value, tab: &str) -> Result<(), Fault> {
    let effect = serde_json::from_value(effect).map_err(Fault::invalid_params)?;
    let accepted = super::instance(PORT)?
        .accept_item_open(caller, &effect, tab)
        .map_err(|e| super::fault_of(&e))?;
    if !accepted {
        return Err(Fault::new(
            "already_open",
            "This managed open was already accepted.",
        ));
    }
    Ok(())
}

/// The service and its lanes must select the same Items instance by its import path.
pub fn items_file(profile: &Path) -> std::path::PathBuf {
    profile.join("items.json")
}

/// The runtime's own waits, but a test profile's `MOMO_TEST_AGENT_SWEEP_MS` sets how often the opened sessions are
/// swept: a finished child a relaunch restored needs three passes to go (start it, settle its message, close it).
fn runtime_options(env: impl Fn(&str) -> Option<String>) -> Value {
    env("MOMO_TEST_MOMO_HOME")
        .filter(|home| !home.is_empty())
        .and_then(|_| env("MOMO_TEST_AGENT_SWEEP_MS")?.parse::<u64>().ok())
        .filter(|ms| *ms >= 100)
        .map_or_else(|| json!({}), |ms| json!({ "sweepMs": ms }))
}

pub fn open(events: &Events, profile: &Path, initial: &Value, invoke: Invoke) -> Result<(), Fault> {
    let options = json!({
        "port":PORT, "state":initial,
        "hostTools":TOOLS["hostTools"], "guiTools":TOOLS["guiTools"],
        "caps":{"services":"desktop","reviewChanged":true,"appPorts":true,"sentMarks":true,"sessionPace":true},
        "files":{
            "fates":profile.join("agent-session-fates.json"),
            "cleanups":profile.join("agent-pending-cleanups.json"),
            "calls":profile.join("agent-control-calls.json"),
            "sendOutbox":profile.join("send-outbox.json"),
            "mailOutbox":profile.join("mail-outbox.json"),
            "attachments":profile.join("agent-attachments"),
            "bots":profile.join("bots.json"),
            "items":items_file(profile),
            "botsRoot":crate::paths::bots_root(&crate::paths::momo_home()),
        },
        "runtime":runtime_options(|name| std::env::var(name).ok())
    });
    let options: OpenParams = serde_json::from_value(options).map_err(Fault::internal)?;
    let port = Port::open_raw(events, PORT, &options.state)?;
    super::start(options, port, Some(invoke))
}

/// Apply the pool's revision through the same ordered state/snapshot path as a hosted window.
pub async fn publish(seq: u64, state: Value) -> Result<(), Fault> {
    super::instance(PORT)?.host.port().push_value(seq, state)
}

#[derive(Clone)]
pub struct HostPort {
    inner: Arc<Port<HostState>>,
    local: Arc<OnceLock<Invoke>>,
}
impl Deref for HostPort {
    type Target = Arc<Port<HostState>>;
    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}
fn invalid(err: serde_json::Error) -> PortError {
    PortError {
        message: err.to_string(),
        code: Some("port_answer".into()),
    }
}
const PORT_CLOSED: &str = "port_closed";
fn desktop_closed() -> PortError {
    PortError {
        message: "The desktop closed".into(),
        code: Some(PORT_CLOSED.into()),
    }
}
fn failed(fault: Fault) -> PortError {
    PortError {
        message: fault.message,
        code: Some(fault.code.into_owned()),
    }
}
/// Whether `error` says only that the desktop is gone (nothing to report then).
pub fn is_closed(error: &PortError) -> bool {
    error.code.as_deref() == Some(PORT_CLOSED)
}

impl HostPort {
    pub(super) fn new(inner: Arc<Port<HostState>>) -> Self {
        Self {
            inner,
            local: Arc::default(),
        }
    }
    pub(super) fn attach(&self, invoke: Invoke) {
        self.local.set(invoke).expect("one desktop host")
    }
    /// Exercise desktop callbacks over isolated test journals without opening
    /// the machine's desktop profile.
    #[cfg(any(test, feature = "test-support"))]
    pub fn test_attach(&self, invoke: Invoke) {
        self.attach(invoke);
    }
    pub(super) async fn fresh(&self) -> Result<Arc<HostState>, PortError> {
        let Some(&invoke) = self.local.get() else {
            return self.inner.fresh().await;
        };
        self.ask_local(invoke, "state", &()).await?;
        Ok(self.state())
    }
    pub(super) async fn ask<T: DeserializeOwned, A: Serialize>(
        &self,
        method: &str,
        args: &A,
    ) -> Result<T, PortError> {
        if let Some(&invoke) = self.local.get() {
            let value = self.ask_local(invoke, method, args).await?;
            serde_json::from_value(value).map_err(invalid)
        } else {
            let raw = self.inner.ask_raw(method, args).await?;
            serde_json::from_str(raw.get()).map_err(invalid)
        }
    }
    pub(super) async fn ask_raw<A: Serialize>(
        &self,
        method: &str,
        args: &A,
    ) -> Result<Box<RawValue>, PortError> {
        let Some(&invoke) = self.local.get() else {
            return self.inner.ask_raw(method, args).await;
        };
        let result = self.ask_local(invoke, method, args).await?;
        to_raw_value(&result).map_err(invalid)
    }
    async fn ask_local<A: Serialize>(
        &self,
        invoke: Invoke,
        method: &str,
        args: &A,
    ) -> Result<Value, PortError> {
        let value = serde_json::to_value(args).map_err(invalid)?;
        if method == "args.parse" {
            return Ok(args::parse(&value));
        }
        tokio::select! {
            biased;
            () = self.inner.until_closed() => Err(desktop_closed()),
            result = invoke(method, value) => result.map_err(failed),
        }
    }
    /// Main's callback for a tell, run in this process: over once it answered, or once the desktop closed first.
    fn run_local<A: Serialize>(
        &self,
        invoke: Invoke,
        method: &str,
        args: &A,
    ) -> impl Future<Output = Result<(), PortError>> + Send + 'static {
        let job = serde_json::to_value(args)
            .map(|value| invoke(method, value))
            .map_err(invalid);
        let port = self.inner.clone();
        async move {
            let job = job?;
            tokio::select! {
                biased;
                () = port.until_closed() => Err(desktop_closed()),
                result = job => result.map(|_| ()).map_err(failed),
            }
        }
    }
    /// A notification, nothing waited for. In this process each runs in a task of its own, so two may be applied in
    /// either order: a caller whose order matters uses `deliver`.
    pub fn tell<A: Serialize>(&self, method: &str, args: &A) {
        let Some(&invoke) = self.local.get() else {
            return self.inner.tell(method, args);
        };
        let job = self.run_local(invoke, method, args);
        tokio::spawn(async move {
            if let Err(error) = job.await
                && !is_closed(&error)
            {
                eprintln!("agent control: {}", error.message);
            }
        });
    }
    /// `tell`, over once main took it: in this process when its callback is done (or failed), over the wire at once
    /// (frames reach main in the order they are written). A caller that awaits each before its next has main apply
    /// them in its order.
    pub async fn deliver<A: Serialize + Sync>(
        &self,
        method: &str,
        args: &A,
    ) -> Result<(), PortError> {
        let Some(&invoke) = self.local.get() else {
            self.inner.tell(method, args);
            return Ok(());
        };
        self.run_local(invoke, method, args).await
    }
}

#[test]
fn a_test_profile_alone_sets_how_often_opened_sessions_are_swept() {
    let sweep = |home: &str, ms: &str| {
        let options = runtime_options(|name| {
            Some(match name {
                "MOMO_TEST_MOMO_HOME" => home.to_owned(),
                _ => ms.to_owned(),
            })
        });
        serde_json::from_value::<crate::agentctl::runtime::RuntimeConfig>(options)
            .unwrap()
            .sweep_ms
    };
    assert_eq!(sweep("/tmp/home", "500"), 500);
    // No test profile, or a period that would spin or turn the timer off: the app's own.
    for (home, ms) in [("", "500"), ("/tmp/home", "0"), ("/tmp/home", "soon")] {
        assert_eq!(sweep(home, ms), 10_000);
    }
}

/// Measure the MCP wire form (inputSchema, no desktop label) with output storage enabled.
/// Run with --nocapture for the per-tool breakdown, including tools outside this budget.
#[test]
fn large_host_schemas_fit_in_16_kib() {
    let (mut tools, gui) = super::split_host_tools(
        serde_json::from_value(TOOLS["hostTools"].clone()).unwrap(),
        serde_json::from_value(TOOLS["guiTools"].clone()).unwrap(),
    );
    tools.extend(gui);
    tools.push(crate::agent::tool_output::schema());
    let sizes: std::collections::BTreeMap<_, _> = tools
        .iter()
        .map(|tool| (tool.name.as_str(), serde_json::to_vec(tool).unwrap().len()))
        .collect();
    assert_eq!(sizes.len(), tools.len(), "each schema is offered once");
    assert!(!sizes.contains_key("momo_a2ui"));
    let large =
        sizes["momo_schedule"] + sizes["momo_session_open"] + sizes["momo_ui"] + sizes["momo_bot"];
    println!(
        "{sizes:#?}\n{} tools, {} bytes including array delimiters",
        tools.len(),
        serde_json::to_vec(&tools).unwrap().len()
    );
    assert!(
        large <= 16 * 1024,
        "four largest schemas grew to {large} bytes"
    );
}

#[tokio::test]
async fn local_answers_move_into_typed_results_and_still_support_raw_and_close() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static TEXT: AtomicUsize = AtomicUsize::new(0);
    let (port, _lines) = super::tests::port_for(json!({}));
    let host = HostPort::new(port);
    host.attach(|method, _| {
        let result = match method {
            "reach" => {
                let text = "owned".to_string();
                TEXT.store(text.as_ptr() as usize, Ordering::Relaxed);
                Value::String(text)
            }
            "storedMessages" => json!([1, 2]),
            _ => unreachable!(),
        };
        Box::pin(async move { Ok(result) })
    });
    let args = json!({"sessionPath":"session"});
    let answer: Option<String> = host.ask("reach", &args).await.unwrap();
    let answer = answer.unwrap();
    assert_eq!(answer, "owned");
    assert_eq!(answer.as_ptr() as usize, TEXT.load(Ordering::Relaxed));
    let raw = host.ask_raw("storedMessages", &args).await.unwrap();
    assert_eq!(raw.get(), "[1,2]");
    host.close();
    assert!(is_closed(
        &host.ask::<Value, _>("reach", &args).await.unwrap_err()
    ));
}

#[tokio::test]
async fn direct_api_host_exposes_and_executes_the_desktop_catalog() {
    use crate::agent::types::{BackendId, DirectApiProvider, ProviderCliKind};
    let dir = tempfile::tempdir().unwrap();
    let backend = BackendId::DirectApi(DirectApiProvider::OpenAi);
    let session = "direct-api-memory-test";
    let lane = "memory-lane";
    let mut state = json!({"enabled":true,"windowOf":{"memory-tab":"win"},"tabs":[{
        "tabId":"memory-tab","title":"Memory","cwd":dir.path(),"status":"ready",
        "laneTab":lane,"sessionPath":session,"backend":backend
    }]});
    let backends = [
        ("omp", BackendId::Omp),
        (
            "claude",
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
        ),
        ("codex", BackendId::ProviderCli(ProviderCliKind::Codex)),
        (
            "antigravity",
            BackendId::ProviderCli(ProviderCliKind::Antigravity),
        ),
    ];
    for (kind, backend) in backends {
        let tab = format!("vault-{kind}");
        state["windowOf"][&tab] = "win".into();
        state["tabs"].as_array_mut().unwrap().push(json!({
            "tabId":tab,"title":"Sign in","cwd":dir.path(),"status":"ready",
            "laneTab":tab,"sessionPath":tab,"backend":backend
        }));
    }
    let (port, _lines) = super::tests::port_for(state.clone());
    let params = json!({"port":port.id(),"state":state,"hostTools":TOOLS["hostTools"],"guiTools":TOOLS["guiTools"]});
    super::start(
        serde_json::from_value(params).unwrap(),
        port.clone(),
        Some(|method, args| {
            let result = match method {
                "stored" => json!([]),
                "guiTool" => {
                    assert_eq!(args["tool"], "gui_preview");
                    let action = &args["args"];
                    match action["action"].as_str() {
                        Some("inspect") => {
                            assert_eq!(args["tabId"], "memory-tab");
                            assert_eq!(action, &json!({"action":"inspect"}));
                        }
                        Some("vaultList") => assert_eq!(action, &json!({"action":"vaultList"})),
                        Some("vaultFill") => assert_eq!(
                            action,
                            &json!({"action":"vaultFill","id":"0123456789abcdef0123456789abcdef"})
                        ),
                        _ => panic!("unexpected preview action"),
                    }
                    json!({"text":"preview result","isError":false})
                }
                _ => Value::Null,
            };
            Box::pin(async move { Ok(result) })
        }),
    )
    .unwrap();
    crate::agent_hooks::install();
    let (control, tab) = momo_agent::hooks::native_host(lane, backend, session).unwrap();
    // OMP, Direct API and the session MCP server share a single, tab-bound Preview tool.
    let name = "gui_preview";
    let preview = control.gui_tools().iter().find(|t| t.name == name).unwrap();
    assert_eq!(
        preview.input_schema["properties"]["action"]["enum"],
        json!([
            "inspect",
            "annotate",
            "clear",
            "click",
            "navigate",
            "vaultList",
            "vaultFill"
        ])
    );
    assert_eq!(preview.input_schema["additionalProperties"], false);
    for enabled in [false, true] {
        let tools = host_tools(enabled);
        let mut found = tools
            .as_array()
            .unwrap()
            .iter()
            .filter(|t| t["name"] == name);
        assert_eq!(found.next().unwrap()["parameters"], preview.input_schema);
        assert!(found.next().is_none());
    }
    let mcp = super::available_host_tools()
        .into_iter()
        .find(|t| t.name == name)
        .unwrap();
    assert_eq!(mcp.input_schema, preview.input_schema);
    for args in [
        json!({"action":"vaultList"}),
        json!({"action":"vaultFill","id":"0123456789abcdef0123456789abcdef"}),
    ] {
        let direct = control
            .gui_tool(&tab, session, name, args.clone(), None)
            .await;
        assert!(!direct.is_error && direct.text == "preview result");
        for (kind, _) in backends {
            let caller = format!("vault-{kind}");
            for lease in [Some(session), Some(caller.as_str())] {
                let answer = super::run_caller_gui_tool(&caller, lease, name, args.clone())
                    .await
                    .unwrap();
                assert_eq!(
                    answer.text == "preview result",
                    lease == Some(caller.as_str())
                );
                assert_eq!(answer.is_error, lease != Some(caller.as_str()));
            }
        }
    }
    let args = json!({"action":"inspect"});
    let direct = control
        .gui_tool(&tab, session, name, args.clone(), None)
        .await;
    assert!(!direct.is_error && direct.text == "preview result");
    for lease in [None, Some("other-session"), Some(session)] {
        let answer = super::run_caller_gui_tool(&tab, lease, name, args.clone())
            .await
            .unwrap();
        assert_eq!(answer.is_error, lease != Some(session));
        assert_eq!(answer.text == "preview result", lease == Some(session));
    }
    // The MCP catalog lists one name. The socket accepts either only on the session's own lease.
    let ui: Vec<_> = super::available_host_tools()
        .into_iter()
        .filter(|tool| crate::agent::tools::is_momo_ui(&tool.name))
        .map(|tool| tool.name)
        .collect();
    assert_eq!(ui, ["momo_ui"]);
    for name in ["momo_ui", "momo_a2ui"] {
        let args = json!({"messages":[{"version":"1.0","createSurface":{
            "surfaceId":"status","components":[{"id":"root","component":"Text","text":"Ready"}]
        }}]});
        let shown = super::run_caller_gui_tool(&tab, Some(session), name, args)
            .await
            .expect("recognized GUI tool");
        assert!(
            !shown.is_error && shown.text.contains("status"),
            "{}",
            shown.text
        );
        let refused = super::run_caller_gui_tool(&tab, None, name, json!({}))
            .await
            .expect("recognized GUI tool");
        assert!(
            refused.is_error
                && refused
                    .text
                    .starts_with("momo_ui failed: only a Momo session")
        );
    }
    for (name, args) in [
        (
            "momo_ptc",
            json!({"steps":[{"id":"list","tool":"momo_sessions","args":{"scope":"stored"}}],"select":["list/count"]}),
        ),
        ("momo_memory", json!({"action":"add","text":"Cache fixed"})),
        ("momo_recall", json!({"query":"cache"})),
        ("momo_skill", json!({"action":"list"})),
        (
            "momo_room",
            json!({"action":"create","name":"Crew","members":["Sol"]}),
        ),
        (
            "momo_generate_image",
            json!({"prompt":"test","output_path":"../escape.png"}),
        ),
        (
            "momo_generate_sound",
            json!({"prompt":"test","output_path":"../escape.wav"}),
        ),
    ] {
        assert!(
            host_tools(true)
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["name"] == name)
        );
        assert!(
            !host_tools(false)
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["name"] == name)
        );
        let schema = control
            .native_tools()
            .iter()
            .find(|t| t.name == name)
            .unwrap();
        // Compare the advertised schema. The private argument parser also carries
        // x-trim directives that must never be sent to the provider.
        let public = TOOLS["hostTools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == name)
            .unwrap();
        assert_eq!(schema.description, public["description"]);
        assert_eq!(schema.input_schema, public["parameters"]);
        // The CLI adapters receive the same schema through MCP tools/list.
        let mcp = super::available_host_tools()
            .into_iter()
            .find(|tool| tool.name == name)
            .unwrap();
        assert_eq!(json!(mcp)["inputSchema"], public["parameters"]);
        assert_eq!(json!(mcp)["description"], public["description"]);
        let media = matches!(name, "momo_generate_image" | "momo_generate_sound");
        if name == "momo_room" {
            assert_eq!(
                schema.input_schema["properties"]["action"],
                TOOLS["arguments"][name]["properties"]["action"]
            );
            assert!(!schema.input_schema.to_string().contains("x-trim"));
        } else if !media {
            assert_eq!(schema.input_schema, TOOLS["arguments"][name]);
        }
        let call = serde_json::from_value(
            json!({"callId":name,"name":name,"arguments":args,"cwd":dir.path()}),
        )
        .unwrap();
        let answer = control.native_tool(&tab, lane, session, &call).await;
        if name == "momo_room" {
            assert!(
                answer.is_error && answer.text.contains("bot's chat"),
                "{}",
                answer.text
            );
        } else if media {
            assert!(
                answer.is_error && answer.text.contains("working folder"),
                "{}",
                answer.text
            );
        } else {
            assert!(!answer.is_error, "{}", answer.text);
            if name == "momo_ptc" {
                let result: Value = serde_json::from_str(&answer.text).unwrap();
                assert_eq!(result["ops"][0]["status"], "succeeded", "{result}");
            }
        }
    }
    assert!(
        std::fs::read_to_string(dir.path().join("MEMORY.md"))
            .unwrap()
            .contains("Cache fixed")
    );
    port.close();
}
