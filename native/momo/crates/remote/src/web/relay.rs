//! The desktop's side of the web edge. Real requests read the bound Mobile web policy and Tailscale
//! directly. Only a webhook asks main (`web.ask`), where the schedule service is still installed.
//! An injected test desktop can supply logins, its approval switch and whois answers independently.

use momo_base::relock::Relock;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio::sync::oneshot;

use super::deps::{
    BoxFuture, Desktop, HookOutcome, HookRequest, Hooks, PairingDetails, PairingOutcome, Peer,
    Whois,
};
use super::devices::Device;
use crate::server::{Call, Events, Fault, Registry, Reply};

#[derive(Default)]
struct State {
    next: u64,
    asks: HashMap<u64, oneshot::Sender<Value>>,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(Mutex::default);

fn state() -> MutexGuard<'static, State> {
    STATE.relock()
}

/// One started host's way to main: its events and main's number for it.
#[derive(Clone)]
pub struct Relay {
    events: Events,
    host: u64,
    profile: Option<PathBuf>,
}

impl Relay {
    pub fn new(events: Events, host: u64, profile: Option<PathBuf>) -> Arc<Self> {
        Arc::new(Self {
            events,
            host,
            profile,
        })
    }

    fn access(&self) -> Option<(Vec<String>, bool)> {
        let profile = self.profile.as_deref()?;
        if super::owner_host(profile, &self.events)? != self.host {
            return None;
        }
        crate::tailscale::mobile_policy(profile, &self.events)
    }

    /// Asks main and waits for its `web.answer`; `None` when main never answers (it went).
    async fn ask(&self, kind: &str, data: Value) -> Option<Value> {
        let (answer, answered) = oneshot::channel();
        let call = {
            let mut state = state();
            state.next += 1;
            let call = state.next;
            state.asks.insert(call, answer);
            call
        };
        let mut message = Map::new();
        message.insert("call".into(), call.into());
        message.insert("host".into(), self.host.into());
        message.insert("kind".into(), kind.into());
        if let Value::Object(fields) = data {
            message.extend(fields);
        }
        self.events.send("web.ask", &message);
        let answer = answered.await.ok();
        state().asks.remove(&call);
        answer
    }

    fn tell(&self, event: &str, data: Value) {
        let mut message = Map::new();
        message.insert("host".into(), self.host.into());
        if let Value::Object(fields) = data {
            message.extend(fields);
        }
        self.events.send(event, &message);
    }
}

fn text_of(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(str::to_owned)
}

impl Desktop for Relay {
    fn confirm_new_devices(&self) -> BoxFuture<'_, Option<bool>> {
        Box::pin(async move {
            if !super::host::listening(self.host) {
                return None;
            }
            if self.profile.is_some() {
                return self.access().map(|(_, confirm)| confirm);
            }
            self.ask("confirmNew", json!({}))
                .await
                .and_then(|v| v.as_bool())
        })
    }

    fn confirm(&self, details: PairingDetails) -> BoxFuture<'_, PairingOutcome> {
        Box::pin(super::pairing::confirm(
            self.host,
            details,
            false,
            self.profile.is_none().then_some(&self.events),
        ))
    }

    fn device_connected(&self, device: &Device) {
        let info = json!({"id": device.device_id, "name": device.name, "tailscaleLogin": device.tailscale_login});
        if self.profile.is_some() {
            momo_base::ipc::pages::broadcast("mobile-web:device-connected", info);
        } else {
            self.tell("web.deviceConnected", json!({"device":info}));
        }
    }

    fn unpaired_auth(&self, address: &str) {
        self.tell("web.unpairedAuth", json!({ "address": address }));
    }

    fn allowed_users(&self) -> BoxFuture<'_, Option<Vec<String>>> {
        Box::pin(async move {
            if self.profile.is_some() {
                // On failure an empty list denies all users. Never reuse a previous request's accounts.
                return Some(self.access().map(|(users, _)| users).unwrap_or_default());
            }
            let users = self.ask("policy", json!({})).await?;
            serde_json::from_value(users).ok()
        })
    }
}

impl Whois for Relay {
    fn peer(&self, address: &str) -> BoxFuture<'_, Option<Peer>> {
        let address = address.to_owned();
        Box::pin(async move {
            let peer = if self.profile.is_some() {
                crate::tailscale::mobile_whois(address).await?
            } else {
                self.ask("whois", json!({ "address": address })).await?
            };
            peer.is_object().then(|| Peer {
                node_id: text_of(peer.get("nodeId")),
                node_name: text_of(peer.get("nodeName")),
                login: text_of(peer.get("login")),
            })
        })
    }
}

impl Hooks for Relay {
    fn webhook(&self, request: HookRequest) -> BoxFuture<'_, HookOutcome> {
        use base64::Engine as _;
        let headers: Map<String, Value> = request
            .headers
            .into_iter()
            .map(|(name, value)| (name, Value::String(value)))
            .collect();
        let data = json!({
            "id": request.id,
            "bearer": request.bearer,
            "headers": headers,
            "body": base64::engine::general_purpose::STANDARD.encode(&request.body),
        });
        Box::pin(async move {
            match self
                .ask("hook", data)
                .await
                .as_ref()
                .and_then(Value::as_str)
            {
                // A call its routine's filters passed over, or a sender's retry of one already taken, is answered as
                // taken too: the sender has nothing to send again.
                Some("fired" | "ignored" | "duplicate") => HookOutcome::Fired,
                // Slack's URL check of a bot's Slack connector, its signature verified: the edge echoes its challenge.
                Some("challenge") => HookOutcome::Challenge,
                Some("denied") => HookOutcome::Denied,
                Some("off") => HookOutcome::Off,
                Some("unknown") => HookOutcome::Unknown,
                _ => HookOutcome::Unavailable,
            }
        })
    }
}

#[derive(Deserialize)]
struct AnswerParams {
    call: u64,
    result: Box<serde_json::value::RawValue>,
}

async fn answer(call: Call) -> Result<Reply, Fault> {
    let params: AnswerParams = call.params()?;
    let waiting = state().asks.remove(&params.call);
    if let Some(waiting) = waiting {
        let value = serde_json::from_str(params.result.get()).unwrap_or(Value::Null);
        let _ = waiting.send(value);
    }
    Reply::json(&Value::Null)
}

pub fn register(registry: &mut Registry) {
    registry.add("web.answer", |call| Box::pin(answer(call)));
}
