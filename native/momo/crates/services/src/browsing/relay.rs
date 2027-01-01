//! The Preview's side of stock omp's browser relay (`tools/browser/relay/`): the extension wire protocol
//! (`relay/protocol.ts`, after stock's `extension-assets/background.js`), the CDP commands the agent may send to the
//! one preview page, and the child sessions (frames, workers) that page's own debugger announced.
//!
//! The shell's agent (`tauri-shell/src/preview/tabs/agent.rs`, B3-53 #444) drives the page's debugger and asks these
//! rules about each relay frame (`preview.agentRelay`). A local attachment's shell events update its sessions and send
//! straight to its socket here. For a paired attachment the shell keeps the sessions checkpoint and posts the core's
//! frames on the paired link through main. Main asks only `endpoint` (the host end of a device's tunnel).
//!
//! Safety (AGENTS.md Preview rules): Electron's per-page debugger can reach other targets (`Target.attachToTarget`
//! onto the app window answers `Runtime.evaluate` there), so only an allowlist of page domains is forwarded, and only
//! to sessions this page's own debugger announced. Navigation off http(s), downloads, file pickers and other targets
//! are refused before the page sees them; a persistent profile's cookies (the person's sign-ins) never reach the agent.
use crate::server::Fault;
use momo_base::hub::{Kind, Outcome, params};
use momo_base::relock::Relock;
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use url::{Host, Url};

// The relay and Preview are built in separate workspaces.
#[path = "../../../shell/src/preview_id.rs"]
mod preview_id;

pub const KIND: Kind = Kind {
    name: "previewRelay",
    open: |_, _, _| Ok(()),
    close: |_| {},
    call: |_, method, raw| Outcome::Now(ask(method, raw)),
};

/// One of the relay's rules, for main's hub kind (`relayExtensionUrl`) and for the shell's agent
/// (`preview.agentRelay`, `tauri-shell/src/preview/tabs/agent.rs`), which plays the extension on a Preview page.
pub fn ask(method: &str, raw: &RawValue) -> Result<Value, Fault> {
    match method {
        "bind" => params::<LocalRelay>(raw).map(|relay| {
            LOCAL_RELAYS.relock().insert(relay.tab, relay);
            Value::Null
        }),
        "unbind" => params::<Attachment>(raw).map(|a| {
            let mut relays = LOCAL_RELAYS.relock();
            if relays
                .get(&a.tab)
                .is_some_and(|relay| relay.binding == a.binding)
            {
                relays.remove(&a.tab);
            }
            Value::Null
        }),
        "rpc" => params::<Rpc>(raw).map(|rpc| rpc.run()),
        "history" => params::<History>(raw).map(|history| json!(history.refusal())),
        "answer" => params::<Answer>(raw).map(Answer::frame),
        "event" => params::<Event>(raw).map(Event::run),
        "detached" => params::<Detached>(raw).map(Detached::run),
        "hello" => params::<Hello>(raw).map(Hello::frame),
        "tabUpdated" => {
            params::<Page>(raw).map(|page| json!({ "t": "tabUpdated", "tab": page.snapshot() }))
        }
        "endpoint" => params::<Endpoint>(raw)
            .map(|endpoint| json!(extension_url(&endpoint.url, &endpoint.token))),
        _ => Err(Fault::new(
            "unknown_method",
            format!("Unknown Preview relay method: {method}"),
        )),
    }
}

/// Stock's `DISCARDED_TABS_PROTOCOL_VERSION`: required for the relay to list our tab.
const DISCARDED_TABS_PROTOCOL: u8 = 1;

/// CDP domains the agent may drive on the page: what stock's browser tool (puppeteer) uses against one page.
/// Everything else is refused, so a new or browser-wide domain stays off until it is listed here. `Browser`,
/// `SystemInfo`, `Tethering`, `Tracing` and `Memory` are deliberately absent; `Target` has its own two-method list.
const ALLOWED_DOMAINS: &[&str] = &[
    "Accessibility",
    "Animation",
    "Audits",
    "CSS",
    "Console",
    "DOM",
    "DOMDebugger",
    "DOMSnapshot",
    "DOMStorage",
    "Debugger",
    "Emulation",
    "Fetch",
    "HeapProfiler",
    "IO",
    "Input",
    "Inspector",
    "Log",
    "Media",
    "Network",
    "Overlay",
    "Page",
    "Performance",
    "PerformanceTimeline",
    "Profiler",
    "Runtime",
    "Security",
    "ServiceWorker",
    "Storage",
];

/// The only `Target.` methods forwarded: the page arms auto-attach over its own frames and workers, and drops one of
/// those sessions again. Electron's per-page debugger does not confine `Target.getTargets` / `attachToTarget` to the
/// page, so every other Target method stays refused.
const ALLOWED_TARGET_METHODS: &[&str] = &["Target.setAutoAttach", "Target.detachFromTarget"];

/// Inside an allowed domain, methods that still reach beyond the page: its tab, files, downloads, TLS.
const REFUSED_METHODS: &[&str] = &[
    "DOM.setFileInputFiles",
    "Input.setInterceptDrags",
    "Page.close",
    "Page.crash",
    "Page.setDownloadBehavior",
    "Page.setInterceptFileChooserDialog",
    "Security.handleCertificateError",
    "Security.setIgnoreCertificateErrors",
    "Security.setOverrideCertificateErrors",
];

/// On a persistent Preview profile's page its cookies are the person's sign-ins: no CDP method hands them to the
/// agent or changes them (the page's own scripts still see what the page sees). That covers reading and writing them,
/// intercepting requests (whose headers carry them: the whole `Fetch` domain too), adding a `Cookie` header, and a
/// credentialed load. An ephemeral page keeps the full Network, Storage and Fetch domains.
const PROFILE_COOKIE_METHODS: &[&str] = &[
    "Network.getAllCookies",
    "Network.getCookies",
    "Network.setCookie",
    "Network.setCookies",
    "Network.deleteCookies",
    "Network.clearBrowserCookies",
    "Network.setExtraHTTPHeaders",
    "Network.setRequestInterception",
    "Network.continueInterceptedRequest",
    "Network.getResponseBodyForInterception",
    "Network.takeResponseBodyForInterceptionAsStream",
    "Network.loadNetworkResource",
    "Storage.getCookies",
    "Storage.setCookies",
    "Storage.clearCookies",
    "Storage.clearDataForOrigin",
    "Storage.clearDataForStorageKey",
    "Storage.runBounceTrackingMitigations",
];

/// Events whose whole point is a request's raw headers and cookies: never forwarded from a persistent profile's page.
const PROFILE_COOKIE_EVENTS: &[&str] = &[
    "Network.requestWillBeSentExtraInfo",
    "Network.responseReceivedExtraInfo",
    "Network.responseReceivedEarlyHintsExtraInfo",
];

/// Fields (lower-cased; header names included) that carry cookie values in `Network` and `Audits` events.
const PROFILE_COOKIE_FIELDS: &[&str] = &[
    "cookie",
    "set-cookie",
    "headerstext",
    "requestheaderstext",
    "associatedcookies",
    "blockedcookies",
    "exemptedcookies",
    "cookieline",
    "rawcookieline",
];

/// Announced targets that are not children of this page (a session onto them is never relayed).
const FOREIGN_TARGET_TYPES: &[&str] = &["page", "tab", "browser"];

const TRACING_REASON: &str = "Momo's preview does not allow Tracing (tab.traceStart): a trace is browser-wide and would record the app's other windows. Use Performance or Profiler on this page instead";

fn cookie_field(name: &str) -> bool {
    PROFILE_COOKIE_FIELDS.contains(&name.to_lowercase().as_str())
}

/// A copy of an event's params without any cookie value: header keys, `{ name, value }` header entries, cookie lists.
fn without_cookies(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(
            items
                .iter()
                .filter(|item| !item["name"].as_str().is_some_and(cookie_field))
                .map(without_cookies)
                .collect(),
        ),
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .filter(|(key, _)| !cookie_field(key))
                .map(|(key, field)| (key.clone(), without_cookies(field)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// The address the Preview may show, normalised (`previewUrl` of `shared/preview.ts`): http(s) without a user name or
/// password.
fn preview_url(value: &str) -> Option<Url> {
    Url::parse(value).ok().filter(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.username().is_empty()
            && url.password().is_none()
    })
}

/// A host this computer reaches on itself: `localhost` and any `*.localhost`, 127.0.0.0/8, `::1`, and the wildcard
/// binds a server may print (`0.0.0.0`, `::`).
fn loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(name)) => {
            let name = name.to_ascii_lowercase();
            let name = name.strip_suffix('.').unwrap_or(&name);
            name == "localhost" || name.ends_with(".localhost")
        }
        Some(Host::Ipv4(address)) => address.octets()[0] == 127 || address.is_unspecified(),
        Some(Host::Ipv6(address)) => address.is_loopback() || address.is_unspecified(),
        None => false,
    }
}

/// A page navigation, popup or download at the shell. Only a loopback address needs the
/// current tab's device and the viewer's live port-tunnel table in the Preview host.
pub(super) fn web_destination(address: &str) -> &'static str {
    match preview_url(address) {
        Some(url) if loopback(&url) => "loopback",
        Some(_) => "web",
        None => "refused",
    }
}

/// Why the preview may not show `url`, or None: `about:blank` or an http(s) page (the rule every navigation shares),
/// and for a paired host's agent never this computer's own addresses.
fn navigation_refusal(url: &Value, block_loopback: bool) -> Option<&'static str> {
    if url == "about:blank" {
        return None;
    }
    let Some(safe) = url.as_str().and_then(preview_url) else {
        return Some("Momo's preview only opens http(s) pages");
    };
    (block_loopback && loopback(&safe)).then_some(
        "Momo's preview does not open this computer's own addresses for a paired computer's agent",
    )
}

/// `Input.DragData` that hands the page files: `files` paths, or an item naming a `file:` URL.
fn drag_carries_files(data: &Value) -> bool {
    let Some(data) = data.as_object() else {
        return false;
    };
    if let Some(files) = data.get("files")
        && !files.as_array().is_some_and(Vec::is_empty)
    {
        return true;
    }
    let names_file = |value: &Value| {
        value.as_str().is_some_and(|text| {
            text.split(['\n', '\r', '\u{2028}', '\u{2029}'])
                .any(|line| {
                    let line =
                        line.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
                    line.get(..5)
                        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("file:"))
                })
        })
    };
    data.get("items")
        .and_then(Value::as_array)
        .is_some_and(|items| {
            items.iter().any(|item| match item {
                Value::Object(fields) => fields.values().any(names_file),
                Value::Array(values) => values.iter().any(names_file),
                _ => false,
            })
        })
}

/// A JSON number as JavaScript's `String(n)` writes it.
fn number_text(number: f64) -> String {
    if number.fract() == 0.0 && number.abs() < 1e21 {
        format!("{number:.0}")
    } else {
        number.to_string()
    }
}

fn is_integer(value: &Value) -> bool {
    value.as_f64().is_some_and(|number| number.fract() == 0.0)
}

/// Why the preview refuses `method` with `params`, or None to forward it. Navigation is checked here because a CDP
/// `Page.navigate` is browser-initiated and skips the preview's `will-frame-navigate` guard. Which session a command
/// addresses is checked by [`Rpc::refused_session`].
fn refused_command(
    method: &str,
    params: &Value,
    block_loopback: bool,
    persistent_profile: bool,
) -> Option<String> {
    let domain = method.find('.').map_or("", |dot| &method[..dot]);
    if persistent_profile && (domain == "Fetch" || PROFILE_COOKIE_METHODS.contains(&method)) {
        return Some(format!(
            "Momo's preview does not allow {method} on a persistent profile's page: its cookies are the person's sign-ins"
        ));
    }
    let allowed = if domain == "Target" {
        ALLOWED_TARGET_METHODS.contains(&method)
    } else {
        ALLOWED_DOMAINS.contains(&domain)
    };
    if !allowed || REFUSED_METHODS.contains(&method) {
        return Some(if domain == "Tracing" {
            TRACING_REASON.to_owned()
        } else {
            format!("Momo's preview does not allow {method}")
        });
    }
    let field = |name: &str| params.get(name).unwrap_or(&Value::Null);
    match method {
        "Page.navigate" => navigation_refusal(field("url"), block_loopback).map(str::to_owned),
        // DevTools' resource loader (source maps): only what the page could fetch from the web, never a local file.
        "Network.loadNetworkResource" => field("url")
            .as_str()
            .and_then(preview_url)
            .is_none()
            .then(|| "Momo's preview only loads http(s) resources".to_owned()),
        // The target URL is read from the page's own history before the command goes out (`History`).
        "Page.navigateToHistoryEntry" => (!is_integer(field("entryId")))
            .then(|| "Momo's preview needs a history entry id to navigate".to_owned()),
        "Input.dispatchDragEvent" => params
            .get("data")
            .is_some_and(drag_carries_files)
            .then(|| "Momo's preview does not allow dropping files onto the page".to_owned()),
        _ => None,
    }
}

/// GUI input is untrusted on both sides of a paired link. Only the page's own
/// host knows whether the destination must also exclude its loopback addresses.
pub fn preview_args(args: &Value, block_loopback: bool) -> Result<(), String> {
    let count = args.as_object().map_or(0, Map::len);
    let short = |key: &str, limit: usize| {
        args[key]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty() && s.chars().count() <= limit)
    };
    let selector = || short("selector", 1024);
    match args["action"].as_str() {
        Some("vaultList" | "vaultFill") => {
            if block_loopback {
                return Err("vault_local_only".into());
            }
            let extra = match args.get("browser") {
                None => 0,
                Some(v) if v == "preview" => 1,
                Some(v) if v == "ego-browser" => {
                    return Err("vault_ego_browser_not_isolated".into());
                }
                _ => return Err("vault_invalid_browser".into()),
            };
            match args["action"].as_str() {
                Some("vaultList") if count == 1 + extra => Ok(()),
                Some("vaultFill")
                    if count == 2 + extra
                        && args["id"].as_str().is_some_and(preview_id::valid_id) =>
                {
                    Ok(())
                }
                _ => Err("vault_invalid_arguments".into()),
            }
        }
        Some("inspect") if count == 1 || (count == 2 && selector()) => Ok(()),
        Some("click") if count == 2 && selector() => Ok(()),
        Some("annotate") if count == 3 && selector() && short("text", 500) => Ok(()),
        Some("clear") if count == 1 => Ok(()),
        Some("navigate") if count == 2 && short("url", 8192) && args["url"] != "about:blank" => {
            match navigation_refusal(&args["url"], block_loopback) {
                None => Ok(()),
                Some(reason) => Err(reason.into()),
            }
        }
        _ => Err("Invalid gui_preview action or arguments".into()),
    }
}

/// One relay → extension frame, with what main knows of the page.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Rpc {
    binding: Option<String>,
    frame: String,
    tab: u64,
    #[serde(default)]
    sessions: Vec<String>,
    #[serde(default)]
    block_loopback: bool,
    #[serde(default)]
    persistent_profile: bool,
    #[serde(default)]
    disposed: bool,
}

/// Stock's `RelayToExtMessage` with `t: "rpc"`; anything else (`pong`, unknown frames) is not one.
struct Call {
    id: Value,
    op: String,
    tab_id: Option<f64>,
    session_id: Option<String>,
    method: Option<String>,
    params: Option<Value>,
}

impl Call {
    fn parse(frame: &str) -> Option<Call> {
        let Value::Object(mut fields) = serde_json::from_str(frame).ok()? else {
            return None;
        };
        let mut optional = |name: &str, valid: fn(&Value) -> bool| match fields.remove(name) {
            None => Some(None),
            Some(value) if valid(&value) => Some(Some(value)),
            Some(_) => None,
        };
        let tab_id = optional("tabId", Value::is_number)?;
        let session_id = optional("sessionId", Value::is_string)?;
        let method = optional("method", Value::is_string)?;
        let params = optional("params", Value::is_object)?;
        if fields.get("t").and_then(Value::as_str) != Some("rpc") {
            return None;
        }
        let (Some(id @ Value::Number(_)), Some(Value::String(op))) =
            (fields.remove("id"), fields.remove("op"))
        else {
            return None;
        };
        Some(Call {
            id,
            op,
            tab_id: tab_id.and_then(|tab| tab.as_f64()),
            session_id: session_id.and_then(|session| session.as_str().map(str::to_owned)),
            method: method.and_then(|method| method.as_str().map(str::to_owned)),
            params,
        })
    }
}

fn rpc_result(id: Value, outcome: Result<Value, String>) -> Value {
    match outcome {
        Ok(result) => json!({ "t": "rpcResult", "id": id, "ok": true, "result": result }),
        Err(error) => json!({ "t": "rpcResult", "id": id, "ok": false, "error": error }),
    }
}

impl Rpc {
    /// null for a frame that is no RPC; `{post}` for one answered here; `{id, run}` for one main carries out on the
    /// page's debugger, or a host-only vault step. Both answer through `answer`.
    fn run(mut self) -> Value {
        if let Some(binding) = &self.binding {
            let relays = LOCAL_RELAYS.relock();
            if let Some(relay) = relays
                .get(&self.tab)
                .filter(|relay| relay.binding == *binding)
            {
                self.sessions.clone_from(&relay.sessions);
                self.persistent_profile |= relay.persistent_profile;
            } else {
                // Dropping just the child sessions would still authorize the root.
                self.disposed = true;
            }
        }
        let Some(call) = Call::parse(&self.frame) else {
            return Value::Null;
        };
        match self.decide(&call) {
            Err(error) => json!({ "post": rpc_result(call.id, Err(error)) }),
            Ok(Decision::Answer(result)) => json!({ "post": rpc_result(call.id, Ok(result)) }),
            Ok(Decision::Run(mut run)) => {
                run.insert("id".into(), call.id);
                Value::Object(run)
            }
        }
    }

    fn decide(&self, call: &Call) -> Result<Decision, String> {
        if self.disposed {
            return Err("The preview stopped sharing this page".into());
        }
        if let Some(tab) = call.tab_id
            && tab != self.tab as f64
            && call.op != "group"
            && call.op != "ungroup"
        {
            return Err(format!("No preview tab {}", number_text(tab)));
        }
        let run = |action: &str| {
            let mut run = Map::new();
            run.insert("run".into(), action.into());
            Ok(Decision::Run(run))
        };
        match call.op.as_str() {
            "preview"
                if call.id.as_i64().is_some_and(|id| id < 0)
                    && call.method.as_deref().is_some_and(|id| !id.is_empty())
                    && call.session_id.is_none()
                    && call.tab_id.is_none() =>
            {
                let args = call.params.as_ref().ok_or("Missing Preview action")?;
                preview_args(args, self.block_loopback)?;
                let mut step = Map::new();
                step.insert("grant".into(), json!(call.method));
                match args["action"].as_str() {
                    Some("vaultList" | "vaultFill") => {
                        step.insert("run".into(), args["action"].clone());
                        if args["action"] == "vaultFill" {
                            step.insert("reference".into(), args["id"].clone());
                        }
                    }
                    _ => {
                        step.insert("run".into(), json!("preview"));
                        step.insert("params".into(), args.clone());
                    }
                }
                Ok(Decision::Run(step))
            }
            "attach" => run("attach"),
            "detach" => run("detach"),
            "send" => {
                let method = call.method.as_deref().unwrap_or("");
                if method.starts_with("Momo.") {
                    // A private browser never has a relay. These two requests
                    // are for the local host only, never forwarded as CDP.
                    let denied = || "Preview credential request refused".to_owned();
                    if self.binding.is_none()
                        || self.block_loopback
                        || call.session_id.is_some()
                        || call.tab_id.is_none()
                    {
                        return Err(denied());
                    }
                    let fields = call.params.as_ref().and_then(Value::as_object);
                    return match method {
                        "Momo.listCredentials" if fields.is_none_or(Map::is_empty) => {
                            run("vaultList")
                        }
                        "Momo.fillCredential" => {
                            let id = fields
                                .filter(|f| f.len() == 1)
                                .and_then(|f| f.get("id"))
                                .and_then(Value::as_str)
                                .filter(|id| preview_id::valid_id(id))
                                .ok_or_else(denied)?;
                            let Decision::Run(mut step) = run("vaultFill")? else {
                                unreachable!()
                            };
                            step.insert("reference".into(), id.into());
                            Ok(Decision::Run(step))
                        }
                        _ => Err(denied()),
                    };
                }
                let params = call.params.clone().unwrap_or(Value::Null);
                if let Some(refused) = refused_command(
                    method,
                    &params,
                    self.block_loopback,
                    self.persistent_profile,
                )
                .or_else(|| self.refused_session(method, &params, call.session_id.as_deref()))
                {
                    return Err(refused);
                }
                let Ok(Decision::Run(mut send)) = run("send") else {
                    unreachable!()
                };
                send.insert("method".into(), method.into());
                if let Some(params) = &call.params {
                    send.insert("params".into(), params.clone());
                }
                if let Some(session) = &call.session_id {
                    send.insert("sessionId".into(), session.as_str().into());
                }
                if method == "Page.navigateToHistoryEntry" {
                    send.insert("history".into(), true.into());
                }
                Ok(Decision::Run(send))
            }
            "activateTab" | "ungroup" => Ok(Decision::Answer(json!({}))),
            // Chrome tab groups have no preview counterpart; nothing is grouped.
            "group" => Ok(Decision::Answer(json!({ "grouped": {} }))),
            "createTab" => {
                Err("Momo's preview is a single page: navigate it instead of opening a tab".into())
            }
            "removeTab" => Err("Momo's preview stays open; the user closes it".into()),
            op => Err(format!("Unknown relay operation {op}")),
        }
    }

    /// Why the preview refuses to address `session` (and the session `params` name), or None.
    fn refused_session(
        &self,
        method: &str,
        params: &Value,
        session: Option<&str>,
    ) -> Option<String> {
        let announced = |session: &str| self.sessions.iter().any(|known| known == session);
        if session.is_some_and(|session| !announced(session)) {
            return Some("Momo's preview only reaches this page's own frames and workers".into());
        }
        (method == "Target.detachFromTarget"
            && !params["sessionId"].as_str().is_some_and(announced))
        .then(|| "Momo's preview only detaches this page's own frames and workers".into())
    }
}

enum Decision {
    Answer(Value),
    Run(Map<String, Value>),
}

/// `Page.navigateToHistoryEntry`'s entry, held to the rule every other navigation follows. Stock's
/// `tab.back()`/`tab.forward()` (puppeteer `goBack`/`goForward`) read `Page.getNavigationHistory` and then jump to an
/// entry id, so main reads the history and the entry's URL is looked up here.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct History {
    #[serde(default)]
    history: Value,
    #[serde(default)]
    params: Value,
    #[serde(default)]
    block_loopback: bool,
}

impl History {
    fn refusal(&self) -> Option<&'static str> {
        let wanted = self.params["entryId"].as_f64();
        let entry = self.history["entries"].as_array().and_then(|entries| {
            entries
                .iter()
                .find(|entry| wanted.is_some() && entry["id"].as_f64() == wanted)
        });
        navigation_refusal(
            entry.map_or(&Value::Null, |entry| &entry["url"]),
            self.block_loopback,
        )
    }
}

/// What main's debugger answered a `send` (or its error), as the relay's `rpcResult`.
#[derive(Deserialize)]
struct Answer {
    id: Value,
    #[serde(default)]
    result: Value,
    error: Option<String>,
}

impl Answer {
    fn frame(self) -> Value {
        match self.error {
            Some(error) => rpc_result(self.id, Err(error)),
            None if self.result.is_object() || self.result.is_array() => {
                rpc_result(self.id, Ok(self.result))
            }
            None => rpc_result(self.id, Ok(json!({}))),
        }
    }
}

/// One event of the page's debugger.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Event {
    tab: Value,
    method: String,
    params: Option<Value>,
    session_id: Option<String>,
    #[serde(default)]
    sessions: Vec<String>,
    #[serde(default)]
    persistent_profile: bool,
}

impl Event {
    /// `{sessions, post}`: the sessions this page's debugger has announced after the event, and the `cdpEvent` to
    /// forward (null: nothing).
    fn run(mut self) -> Value {
        self.track();
        let sessions = std::mem::take(&mut self.sessions);
        json!({ "sessions": sessions, "post": self.frame() })
    }

    fn frame(self) -> Value {
        if self.persistent_profile && PROFILE_COOKIE_EVENTS.contains(&self.method.as_str()) {
            Value::Null
        } else {
            let mut post = Map::new();
            post.insert("t".into(), "cdpEvent".into());
            post.insert("tabId".into(), self.tab);
            if let Some(session) = self.session_id.filter(|session| !session.is_empty()) {
                post.insert("sessionId".into(), session.into());
            }
            let scrub = self.persistent_profile
                && (self.method.starts_with("Network.") || self.method.starts_with("Audits."));
            if let Some(params) = self.params {
                post.insert(
                    "params".into(),
                    if scrub {
                        without_cookies(&params)
                    } else {
                        params
                    },
                );
            }
            post.insert("method".into(), self.method.into());
            Value::Object(post)
        }
    }

    /// Frames and workers of this page announce their session; other pages, tabs and the browser never count.
    fn track(&mut self) {
        let Some(params) = &self.params else {
            return;
        };
        let Some(session) = params["sessionId"].as_str() else {
            return;
        };
        match self.method.as_str() {
            "Target.detachedFromTarget" => self.sessions.retain(|known| known != session),
            "Target.attachedToTarget"
                if params["targetInfo"]["type"]
                    .as_str()
                    .is_some_and(|kind| !FOREIGN_TARGET_TYPES.contains(&kind))
                    && !self.sessions.iter().any(|known| known == session) =>
            {
                self.sessions.push(session.to_owned());
            }
            _ => {}
        }
    }
}

/// One stock debugger attachment granted by the Preview host. A replacement has a fresh
/// binding even if it reuses the page and socket; events from the preceding one then have no recipient.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LocalRelay {
    tab: u64,
    socket: u64,
    binding: String,
    persistent_profile: bool,
    #[serde(skip)]
    sessions: Vec<String>,
}

#[derive(Deserialize)]
struct Attachment {
    tab: u64,
    binding: String,
}

static LOCAL_RELAYS: LazyLock<Mutex<HashMap<u64, LocalRelay>>> = LazyLock::new(Mutex::default);

#[derive(Deserialize)]
struct LocalEvent {
    binding: String,
    #[serde(flatten)]
    event: Event,
}

/// Admit the event, update the checkpoint and enqueue its frame before admitting the next shell call.
pub(super) fn local_event(call: crate::server::Call) -> crate::server::Answer {
    crate::server::at_once(call.params::<LocalEvent>().and_then(
        |LocalEvent { binding, mut event }| {
            let mut relays = LOCAL_RELAYS.relock();
            if let Some(relay) = event.tab.as_u64().and_then(|tab| relays.get_mut(&tab))
                && relay.binding == binding
            {
                event.persistent_profile |= relay.persistent_profile;
                event.sessions = std::mem::take(&mut relay.sessions);
                event.track();
                relay.sessions = std::mem::take(&mut event.sessions);
                let frame = event.frame();
                if !frame.is_null() {
                    momo_remote::remotebytes::send_relay_frame(relay.socket, frame.to_string());
                }
            }
            crate::server::Reply::json(&Value::Null)
        },
    ))
}

/// Direct shell call for an attached Preview relay. Target membership changes still use
/// the session checkpoint path. A persistent profile's raw Network data never reaches main.
pub(super) fn frame(call: crate::server::Call) -> crate::server::Answer {
    crate::server::at_once(call.params::<Event>().and_then(|event| {
        if event.method.starts_with("Target.") {
            return Err(Fault::invalid_params(
                "target event needs the relay checkpoint",
            ));
        }
        crate::server::Reply::json(&event.frame())
    }))
}

/// The page's debugger was let go: its announced sessions end with it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Detached {
    tab: Value,
    reason: String,
    relay_initiated: bool,
}

impl Detached {
    fn run(self) -> Value {
        json!({
            "sessions": [],
            "post": {
                "t": "detached",
                "tabId": self.tab,
                "reason": self.reason,
                "relayInitiated": self.relay_initiated,
            },
        })
    }
}

/// The preview page as the relay sees it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    id: Value,
    url: String,
    title: String,
    #[serde(default)]
    user_agent: String,
}

impl Page {
    /// Stock's `TabSnapshot`.
    fn snapshot(&self) -> Value {
        json!({
            "tabId": self.id,
            "url": self.url,
            "title": self.title,
            "active": true,
            "discarded": false,
            "windowId": 1,
            "pinned": false,
            "groupId": -1,
        })
    }
}

/// The extension's first message: our single tab, and whether a debugger is already ours.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Hello {
    instance_id: String,
    page: Page,
    attached: bool,
}

impl Hello {
    fn frame(self) -> Value {
        json!({
            "t": "hello",
            "instanceId": self.instance_id,
            "userAgent": self.page.user_agent,
            "browserVersion": browser_version(&self.page.user_agent),
            "discardedTabsProtocol": DISCARDED_TABS_PROTOCOL,
            "tabs": [self.page.snapshot()],
            "attachedTabIds": if self.attached { vec![json!(self.page.id)] } else { Vec::new() },
        })
    }
}

/// The first `Chrome/<digits and dots>` of a user agent.
fn browser_version(user_agent: &str) -> String {
    user_agent
        .match_indices("Chrome/")
        .find_map(|(at, prefix)| {
            let rest = &user_agent[at + prefix.len()..];
            let length = rest
                .find(|c: char| !(c.is_ascii_digit() || c == '.'))
                .unwrap_or(rest.len());
            (length > 0).then(|| format!("Chrome/{}", &rest[..length]))
        })
        .unwrap_or_else(|| "Chrome/unknown".into())
}

#[derive(Deserialize)]
struct Endpoint {
    url: String,
    token: String,
}

/// The relay endpoint the bridge returned, accepted only as stock's loopback relay (`http://127.0.0.1:<port>`) with a
/// token; anything else is refused so the preview never dials elsewhere.
fn extension_url(url: &str, token: &str) -> Option<String> {
    let parsed = Url::parse(url).ok()?;
    let port = parsed.port()?;
    let token_ok = token.len() >= 16
        && token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-');
    (parsed.scheme() == "http"
        && parsed.host_str() == Some("127.0.0.1")
        && parsed.path().trim_end_matches('/').is_empty()
        && parsed.query().is_none_or(str::is_empty)
        && parsed.username().is_empty()
        && parsed.password().is_none()
        && token_ok)
        .then(|| format!("ws://127.0.0.1:{port}/ext?token={token}"))
}

#[cfg(test)]
#[test]
fn common_vault_actions_require_local_grant_and_only_an_opaque_reference() {
    let id = "1a3456789abcdef0123456789abcdef0";
    let step = |args: Value, remote| {
        Rpc {
            frame: json!({"t":"rpc","op":"preview","id":-1,"method":"grant","params":args})
                .to_string(),
            binding: None,
            sessions: vec![],
            tab: 29,
            disposed: false,
            persistent_profile: false,
            block_loopback: remote,
        }
        .run()
    };
    for args in [
        json!({"action":"vaultList"}),
        json!({"action":"vaultFill","id":id}),
    ] {
        let run = step(args.clone(), false);
        assert_eq!(run["run"], args["action"]);
        assert_eq!(run["grant"], "grant");
        if args["action"] == "vaultFill" {
            assert_eq!(run["reference"], id);
        }
        assert_eq!(step(args, true)["post"]["ok"], false);
    }
    for args in [
        json!({"action":"vaultFill"}),
        json!({"action":"vaultFill","id":"bad"}),
        json!({"action":"vaultList","url":"synthetic-extra"}),
        json!({"action":"vaultFill","id":id,"selector":"synthetic-extra"}),
        json!({"action":"vaultFill","id":id,"approved":true}),
        json!({"action":"vaultFill","id":id,"secret":"synthetic-extra"}),
    ] {
        let denied = step(args, false);
        assert_eq!(denied["post"]["ok"], false);
        assert!(!denied.to_string().contains("synthetic-extra"));
    }
    assert_eq!(
        preview_args(
            &json!({"action":"vaultFill","id":id,"browser":"ego-browser"}),
            false
        ),
        Err("vault_ego_browser_not_isolated".into())
    );
}

#[cfg(test)]
mod tests;
