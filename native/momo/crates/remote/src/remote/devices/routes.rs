//! What a device's link to this computer's host answers in the core, before main reads the frame (was
//! `RemoteHost.#serveName` and the host's `exchangeDeviceOrder` in `src/main/remote/host-server.ts` and `devices.ts`).
//! The link's [`host_router`] (`LinkOptions.router`, `host.rs`) takes a request whose method is one of these, answers
//! it on the same link and leaves every other frame to main:
//!
//! - `sidebar.deviceOrder.exchange`: the device's sidebar ranks merged and the merged rows answered, while the device
//!   may use this computer (`section_order.rs`, `remote_blocked` otherwise).
//! - `peer.name`: the device named itself; its record takes the name and the instance tells its state
//!   (`naming.rs`).
//! - `host.rename`: the device renamed this computer, stored and announced as a name set in Settings is
//!   (`naming.rs`).
//!
//! A name that is not a device name is refused `invalid_name`; an instance that is gone refuses the request.

use std::borrow::Cow;
use std::sync::Arc;

use serde::Deserialize;
use serde_json::{Value, json};

use super::super::codec::scan;
use super::super::link::{Command, Router};
use super::schedules::Method as ScheduleMethod;
use super::section_order::EXCHANGE;
use super::{Devices, instance};
use crate::server::Fault;

/// `NAME_METHODS` (app-protocol.ts): the methods a device names itself and renames this computer with.
pub(super) const PEER_NAME: &str = "peer.name";
pub(super) const HOST_RENAME: &str = "host.rename";

/// A request the core answers on a host link.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Route {
    Exchange,
    PeerName,
    HostRename,
}

impl Route {
    fn of(method: &str) -> Option<Self> {
        match method {
            EXCHANGE => Some(Self::Exchange),
            PEER_NAME => Some(Self::PeerName),
            HOST_RENAME => Some(Self::HostRename),
            _ => None,
        }
    }

    async fn serve(self, devices: &Devices, link: u64, params: &Value) -> Result<Value, Fault> {
        match self {
            Self::Exchange => devices.serve_exchange(link, params).await,
            Self::PeerName => devices.serve_peer_name(link, params).map(|()| Value::Null),
            Self::HostRename => devices
                .serve_host_rename(link, params)
                .await
                .map(|()| Value::Null),
        }
    }

    /// The answer while the link's instance is gone.
    fn unavailable(self) -> Fault {
        match self {
            Self::Exchange => super::section_order::refused(),
            Self::PeerName | Self::HostRename => Fault::new(
                "remote_unavailable",
                "Remote devices service is not connected",
            ),
        }
    }
}

#[derive(Deserialize)]
struct Request {
    id: u64,
    #[serde(default)]
    params: Value,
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

/// What host link `link` of instance `devices` reads before main: the requests above, answered on the link.
pub fn host_router(devices: u64, link: u64) -> Router {
    Arc::new(move |kind, json| {
        let Some(method) = method_of(kind, json) else {
            return false;
        };
        if let Some(schedule) = ScheduleMethod::of(&method) {
            check_schedule(json, schedule);
            return false;
        }
        let Some(route) = Route::of(&method) else {
            return false;
        };
        let Ok(request) = serde_json::from_slice::<Request>(json) else {
            return false;
        };
        tokio::spawn(async move {
            let answer = match instance(devices) {
                Some(devices) => route.serve(&devices, link, &request.params).await,
                None => Err(route.unavailable()),
            };
            let reply = match answer {
                Ok(result) => json!({"t": "res", "id": request.id, "ok": true, "result": result}),
                Err(fault) => json!({
                    "t": "res",
                    "id": request.id,
                    "ok": false,
                    "error": {"code": fault.code, "message": fault.message},
                }),
            };
            let held = super::super::state().links.get(&link).cloned();
            if let (Some(held), Ok(bytes)) = (held, serde_json::to_vec(&reply)) {
                held.command(Command::Send(bytes));
            }
        });
        true
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(route("req", EXCHANGE), Some(Route::Exchange));
        assert_eq!(route("req", PEER_NAME), Some(Route::PeerName));
        assert_eq!(route("req", HOST_RENAME), Some(Route::HostRename));
        assert_eq!(route("req", "tab.open"), None);
        assert_eq!(route("evt", EXCHANGE), None);
        assert_eq!(route("evt", PEER_NAME), None);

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
