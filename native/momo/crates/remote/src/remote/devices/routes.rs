//! What a device's link to this computer's host answers in the core, before main reads the frame (was
//! `RemoteHost.#serveName` and the host's `exchangeDeviceOrder` in `src/main/remote/host-server.ts` and `devices.ts`).
//! The link's [`host_router`] (`LinkOptions.router`, `host.rs`) takes a request whose method is one of these, answers
//! it on the same link and leaves every other frame to main:
//!
//! - Paired machine settings and updates (`host_machine.rs`), using this host's local handlers.
//! - `sidebar.deviceOrder.exchange`: the device's sidebar ranks merged and the merged rows answered, while the device
//!   may use this computer (`section_order.rs`, `remote_blocked` otherwise).
//! - `homeRepo.binding.exchange`: only on a live pinned desktop link (`home_binding.rs`).
//! - `peer.name`: the device named itself; its record takes the name and the instance tells its state
//!   (`naming.rs`).
//! - `host.rename`: the device renamed this computer, stored and announced as a name set in Settings is
//!   (`naming.rs`).
//!
//! A name that is not a device name is refused `invalid_name`; an instance that is gone refuses the request.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use momo_base::relock::Relock;
use serde::Deserialize;
use serde_json::{Value, json};

use super::super::codec::{CodecError, MAX_FRAME_BYTES, scan};
use super::super::link::{Command, Router};
use super::home_binding::{self, Exchange};
use super::host_machine;
use super::schedules::Method as ScheduleMethod;
use super::section_order::EXCHANGE;
use super::tab::LinkError;
use super::{Devices, instance};
use crate::server::Fault;

/// `NAME_METHODS` (app-protocol.ts): the methods a device names itself and renames this computer with.
pub(super) const PEER_NAME: &str = "peer.name";
pub(super) const HOST_RENAME: &str = "host.rename";

pub type PeerReply = Result<Value, LinkError>;

impl From<Fault> for LinkError {
    fn from(fault: Fault) -> Self {
        Self {
            code: fault.code.into_owned(),
            message: fault.message,
            holder: None,
        }
    }
}

/// Identity assigned by the authenticated link. Never reconstructed from operation parameters.
pub struct WireRequest {
    pub link: u64,
    pub key: String,
}

/// Bound only on shell-owned links. The peer identity is always taken from the
/// authenticated connection, and the handler receives no method outside this list.
pub type Desktop = fn(
    crate::server::Events,
    String,
    String,
    String,
    Value,
    WireRequest,
) -> crate::server::Closing<'static, PeerReply>;

impl Devices {
    pub fn web_link_changed(&self, url: Value) {
        self.announce(
            |_| true,
            super::host_view::MOBILE_WEB_LINK_EVENT,
            json!({"url":url}),
        );
    }

    pub fn schedules_changed(&self, state: Value) {
        self.announce(|_| true, super::notices::SCHEDULES_EVENT, state);
    }

    pub fn bind_desktop(&self, handler: Desktop) {
        let _ = self.desktop.set(handler);
    }
}

/// Peer RPC names bound only by the authenticated native desktop. No fallback
/// to a generic IPC handler. Older hosts without this binding still use main.
pub const DESKTOP_METHODS: &[&str] = &[
    super::host_view::MOBILE_WEB_LINK_METHOD,
    "fs.listDirs",
    momo_base::fs::workspace::READ_IMAGE,
    "workspace.default",
    "host.bots.command",
    "host.bots.home",
    "host.bots.list",
    "host.bots.unlist",
    "host.bots.itemsV2",
    "host.bots.itemsChange",
    "sessions.list",
    "sessions.summaries",
    "sessions.remoteOpened",
    "sessions.deleted",
    "sessions.delete",
    "sessions.deleteIfClosed",
    "sessions.messages",
    "sessions.tail",
    "sessions.pace",
    "sessions.kindFor",
    "sessions.folder",
    "sessions.rename",
    "sessions.move",
    "sessions.stop",
    "sessions.links",
    "sessions.search",
    "sessions.targets",
    "sessions.artwork",
    "sessions.pullRequest",
    "host.projects.command",
    "tab.open",
    "tab.start",
    "tab.restart",
    "tab.command",
    "tab.shown",
    "tab.sideChannel",
    "tab.close",
    "tab.closeIfIdle",
    "tab.adoptCwd",
    "tab.cancelWait",
    "tab.continueCut",
    "tab.dismissCut",
    "tab.syncImageGeneration",
    "tabs.kept",
    "host.signIn.callback",
    "host.accounts",
    "host.botConnectors.import",
    "terminal.shells",
    "terminal.request",
    "host.homeRepo.read",
    "host.homeRepo.manage",
    "host.homeRepo.save",
    "host.memory.pull",
    "host.memory.push",
    "host.memory.conclusions.pull",
    "host.memory.conclusions.push",
    "host.schedules.create",
    "host.schedules.command",
    "host.schedules.log",
    "fs.list",
    "fs.read",
    "fs.stat",
    "fs.search",
    "fs.mutate",
    "host.fs.readBinary",
    momo_base::fs::workspace::FILE_PREVIEW,
    "host.fs.readRange",
    "host.fs.format",
    "host.files.upload",
    "host.files.uploadPart",
    "host.files.attachment",
    "host.files.attachmentExport",
    "sessions.handoff.folder",
    "sessions.handoff.put",
    "sessions.handoff.commit",
    "sessions.handoff.abort",
    "host.git.facts",
    "host.git.evidence",
    "host.git.landing",
    "host.git.create",
    "host.git.merge",
    "host.git.retire",
    "host.git.discard",
    "host.item.fence",
    "host.item.backend",
    "host.item.accept",
    "host.item.worktree",
    "host.item.open",
    "host.item.start",
    "host.item.restart",
    "host.item.command",
    "host.item.verdict",
    "host.item.artifact",
    super::host_call::ARTIFACT_READ_METHOD,
    "host.previewRelay.open",
    "host.previewRelay.send",
    "host.previewRelay.close",
    "host.portTunnel.connect",
    "host.portTunnel.send",
    "host.portTunnel.close",
    "host.bench.run",
    "host.bench.abort",
    "host.modelSetup.run",
    "host.modelSetup.status",
    "host.modelSetup.abort",
];

/// A request the core answers on a host link.
#[derive(Clone, Copy)]
enum Route {
    Unsupported,
    Desktop(&'static str),
    Exchange,
    Record(Exchange),
    PeerName,
    HostRename,
    Machine(&'static host_machine::Binding),
}

impl Route {
    fn of(method: &str) -> Option<Self> {
        match method {
            EXCHANGE => Some(Self::Exchange),
            home_binding::HOME_BINDING_EXCHANGE => Some(Self::Record(Exchange::Home)),
            home_binding::ROLE_EXCHANGE => Some(Self::Record(Exchange::Roles)),
            PEER_NAME => Some(Self::PeerName),
            HOST_RENAME => Some(Self::HostRename),
            _ => host_machine::lookup(method).map(Self::Machine),
        }
    }

    async fn serve(self, devices: &Devices, link: u64, params: &Value, key: String) -> PeerReply {
        match self {
            // With no Node listener an unknown request would otherwise wait
            // for the client's timeout, disabling mixed-version fallbacks.
            Self::Unsupported => Err(Fault::new(
                "unsupported",
                "This host does not support that request",
            )),
            Self::Desktop(method) => {
                let peer = host_machine::authorized_peer(devices, link)?;
                let handler = devices.desktop.get().ok_or_else(|| self.unavailable())?;
                if params.is_null() {
                    return Err(Fault::invalid_params("Invalid peer request").into());
                }
                return handler(
                    devices.events.clone(),
                    devices.identity.device_id.clone(),
                    peer,
                    method.into(),
                    params.clone(),
                    WireRequest { link, key },
                )
                .await;
            }
            Self::Machine(service) => host_machine::serve(devices, link, service, params).await,
            Self::Exchange => devices.serve_exchange(link, params).await,
            Self::Record(kind) => devices.serve_record(kind, link, params).await,
            Self::PeerName => devices.serve_peer_name(link, params).map(|()| Value::Null),
            Self::HostRename => devices
                .serve_host_rename(link, params)
                .await
                .map(|()| Value::Null),
        }
        .map_err(Into::into)
    }

    /// The answer while the link's instance is gone.
    fn unavailable(self) -> Fault {
        match self {
            Self::Exchange => super::section_order::refused(),
            Self::Record(_) => home_binding::refused(),
            Self::Unsupported
            | Self::Desktop(_)
            | Self::PeerName
            | Self::HostRename
            | Self::Machine(_) => Fault::new(
                "remote_unavailable",
                "Remote devices service is not connected",
            ),
        }
    }
}

#[derive(Deserialize)]
struct Head<'a> {
    #[serde(borrow)]
    method: Option<Cow<'a, str>>,
}

fn method_of<'a>(kind: &str, frame: &'a [u8]) -> Option<Cow<'a, str>> {
    if kind != "req" {
        return None;
    }
    if let Ok(head) = serde_json::from_slice::<Head>(frame) {
        return head.method;
    }
    // Main's JSON.parse still sees the last method in an ambiguous envelope. Schedule params
    // must be checked there too; all other frames retain their previous route to main.
    let raw = scan::Value::root(frame)?.get("method")?;
    let name: String = serde_json::from_slice(raw.raw()).ok()?;
    ScheduleMethod::of(&name).map(|_| Cow::Owned(name))
}

/// Project only params, retaining the original request envelope for main's epoch, id and cancellation
/// checks. Null tells its schedule dispatcher to refuse the request before calling the service.
fn check_schedule(frame: &mut Vec<u8>, method: ScheduleMethod) {
    let Some(params) = scan::Value::root(frame).and_then(|v| v.get("params")) else {
        return;
    };
    let raw = params.raw();
    let start = raw.as_ptr() as usize - frame.as_ptr() as usize;
    let checked = method
        .wire_params(params)
        .unwrap_or_else(|| b"null".to_vec());
    frame.splice(start..start + raw.len(), checked);
}

/// WireRequest and WireCancel use nonnegative JS safe integers. Older peers send no epoch.
fn request_id(frame: scan::Value<'_>) -> Option<u64> {
    let id = frame.get("id")?.number()?;
    (id.fract() == 0.0 && (0.0..=9_007_199_254_740_991.0).contains(&id)).then_some(id as u64)
}

fn request(frame: &[u8]) -> Option<(u64, Value)> {
    let root = scan::Value::root(frame)?;
    let id = request_id(root)?;
    if let Some(epoch) = root.get("epoch") {
        let epoch: String = serde_json::from_slice(epoch.raw()).ok()?;
        if !super::notices::is_uuid(&epoch) {
            return None;
        }
    }
    let params = serde_json::from_slice(root.get("params")?.raw()).ok()?;
    Some((id, params))
}

fn reply(id: u64, answer: PeerReply) -> Vec<u8> {
    let error = |fault| {
        let mut frame = super::client::answer_json(&Err(fault));
        frame["t"] = json!("res");
        frame["id"] = json!(id);
        frame["ok"] = json!(false);
        frame
    };
    let frame = match answer {
        Ok(result) => json!({"t": "res", "id": id, "ok": true, "result": result}),
        Err(fault) => error(fault),
    };
    let bytes = serde_json::to_vec(&frame).expect("JSON response");
    if bytes.len() <= MAX_FRAME_BYTES {
        return bytes;
    }
    let message = CodecError::FrameTooLarge(bytes.len()).to_string();
    serde_json::to_vec(&error(LinkError::new("too_large", &message))).expect("JSON error")
}

/// What host link `link` of instance `devices` reads before main. As in RemoteHost, a cancel
/// withdraws the reply but never interrupts a write. Pending IDs belong only to this link.
pub fn host_router(devices: u64, link: u64) -> Router {
    let pending = Arc::new(Mutex::new(HashMap::new()));
    // A link sends tunnel chunks in byte order. Tokio tasks can otherwise
    // run a send before its connect, or swap two adjacent chunks.
    let tunnel_tail = Mutex::new(None::<tokio::sync::oneshot::Receiver<()>>);
    Arc::new(move |kind, json| {
        if kind == "cancel"
            && let Some(id) = scan::Value::root(json).and_then(request_id)
            && let Some(cancelled) = pending.relock().get_mut(&id)
        {
            *cancelled = true;
            return true;
        }
        let Some(method) = method_of(kind, json) else {
            return false;
        };
        let bound = instance(devices).is_some_and(|owner| owner.desktop.get().is_some());
        let route = Route::of(&method).or_else(|| {
            bound.then(|| {
                DESKTOP_METHODS
                    .iter()
                    .find(|name| **name == method)
                    .map_or(Route::Unsupported, |name| Route::Desktop(name))
            })
        });
        if let Some(schedule) = ScheduleMethod::of(&method) {
            check_schedule(json, schedule);
        }
        let Some(route) = route else {
            return false;
        };
        let Some((id, params)) = request(json) else {
            return false;
        };
        let epoch = scan::Value::root(json)
            .and_then(|v| v.get("epoch"))
            .and_then(|v| serde_json::from_slice::<String>(v.raw()).ok())
            .unwrap_or_else(|| format!("link-{link}"));
        let key = format!("{epoch}:{id}");
        let pending = Arc::clone(&pending);
        {
            let mut entries = pending.relock();
            if entries.contains_key(&id) {
                return true;
            }
            entries.insert(id, false);
        }
        let order = match route {
            Route::Desktop(name)
                if name.starts_with("host.portTunnel.")
                    || name.starts_with("host.previewRelay.") =>
            {
                let (tx, rx) = tokio::sync::oneshot::channel();
                Some((tunnel_tail.relock().replace(rx), tx))
            }
            _ => None,
        };
        tokio::spawn(async move {
            let _turn = if let Some((previous, done)) = order {
                if let Some(previous) = previous {
                    let _ = previous.await;
                }
                Some(done)
            } else {
                None
            };
            let answer = match instance(devices) {
                Some(devices) => route.serve(&devices, link, &params, key).await,
                None => Err(route.unavailable().into()),
            };
            if pending.relock().remove(&id) != Some(false) {
                return;
            }
            let held = super::super::state().links.get(&link).cloned();
            if let Some(held) = held {
                held.command(Command::Send(reply(id, answer)));
            }
        });
        true
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_large_report_returns_an_error_on_the_link_instead_of_closing_it() {
        let frame = reply(4, Ok(Value::String("x".repeat(MAX_FRAME_BYTES))));
        let response: Value = serde_json::from_slice(&frame).unwrap();
        assert_eq!(response["id"], 4);
        assert_eq!(response["ok"], false);
        assert_eq!(response["error"]["code"], "too_large");
    }

    #[test]
    fn checks_request_numbers_and_epochs_before_starting_work() {
        assert_eq!(request(br#"{"id":2.0,"params":{}}"#), Some((2, json!({}))));
        assert_eq!(
            request(br#"{"id":0,"epoch":"12345678-1234-4321-89ab-123456789abc","params":null}"#),
            Some((0, Value::Null))
        );
        for invalid in [
            json!(-1),
            json!(0.5),
            json!("1"),
            json!(9_007_199_254_740_992_u64),
        ] {
            assert!(request(json!({"id":invalid,"params":{}}).to_string().as_bytes()).is_none());
        }
        assert!(request(br#"{"id":2,"epoch":"bad","params":{}}"#).is_none());
        assert!(request(br#"{"id":2,"epoch":null,"params":{}}"#).is_none());
    }

    #[tokio::test]
    async fn only_the_link_answering_a_request_takes_its_cancel() {
        let router = host_router(0, 0);
        let mut request = br#"{"t":"req","id":1,"method":"peer.name","params":{}}"#.to_vec();
        let mut cancel = br#"{"t":"cancel","id":1}"#.to_vec();
        assert!(router("req", &mut request));
        assert!(!host_router(0, 1)("cancel", &mut cancel));
        assert!(router("cancel", &mut cancel));
        assert!(!router("cancel", &mut br#"{"t":"cancel","id":2}"#.to_vec()));
    }

    #[test]
    fn a_host_link_takes_only_the_requests_the_core_answers() {
        let frame = |kind: &str, method: &str| {
            json!({"t": kind, "id": 1, "method": method, "event": method}).to_string()
        };
        let route = |kind: &str, method: &str| {
            method_of(kind, frame(kind, method).as_bytes())
                .as_deref()
                .and_then(Route::of)
        };
        assert!(matches!(route("req", EXCHANGE), Some(Route::Exchange)));
        assert!(matches!(route("req", PEER_NAME), Some(Route::PeerName)));
        assert!(matches!(route("req", HOST_RENAME), Some(Route::HostRename)));
        assert!(route("req", "tab.open").is_none());
        assert!(route("evt", EXCHANGE).is_none());
        assert!(route("evt", PEER_NAME).is_none());

        let router = host_router(0, 0);
        assert!(!router("req", &mut frame("req", "tab.open").into_bytes()));
        assert!(!router("evt", &mut frame("evt", HOST_RENAME).into_bytes()));
        let mut duplicate =
            br#"{"t":"req","id":1,"method":"other","method":"host.rename"}"#.to_vec();
        assert!(!router("req", &mut duplicate));
        // A request without an id is left to main, which ignores it.
        assert!(!router(
            "req",
            &mut br#"{"t":"req","method":"sidebar.deviceOrder.exchange"}"#.to_vec()
        ));
        assert!(!router(
            "req",
            &mut br#"{"t":"req","method":"peer.name"}"#.to_vec()
        ));
    }
}

#[cfg(any(test, feature = "test-support"))]
mod loopback;
#[cfg(any(test, feature = "test-support"))]
pub use loopback::{Loopback, LoopbackNetwork};
