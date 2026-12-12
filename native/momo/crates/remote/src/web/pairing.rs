//! Desktop approvals shared by phone and computer pairing. Install, answer, list and drain run on
//! the wire's read loop; only the visit waiting for its answer runs in a separate task.

use momo_base::relock::Relock;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::oneshot;

use super::deps::{PairingDetails, PairingOutcome};
use super::devices::{DEFAULT_GRANTS, sanitize_grants};
use crate::clock;
use crate::server::{Answer, Call, Events, Fault, Registry, Reply, at_once};

#[derive(Deserialize, Serialize)]
struct Request {
    id: String,
    grants: Vec<String>,
    #[serde(flatten)]
    details: Map<String, Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Visit {
    host: u64,
    request: Request,
    deadline_ms: u64,
}

struct Pending {
    visit: Visit,
    timer: clock::Timer,
    answer: oneshot::Sender<PairingOutcome>,
}

static PENDING: Mutex<Vec<Pending>> = Mutex::new(Vec::new());

fn pending() -> MutexGuard<'static, Vec<Pending>> {
    PENDING.relock()
}

fn take(host: u64, id: &str) -> Option<Pending> {
    let mut entries = pending();
    let index = entries
        .iter()
        .position(|p| p.visit.host == host && p.visit.request.id == id)?;
    let entry = entries.remove(index);
    entry.timer.cancel();
    Some(entry)
}

/// Register before notifying windows so an immediate desktop answer always finds its request.
fn install(visit: Visit) -> Option<oneshot::Receiver<PairingOutcome>> {
    let host = visit.host;
    let id = visit.request.id.clone();
    let remaining = visit.deadline_ms.saturating_sub(clock::now_ms());
    if remaining == 0 {
        return None;
    }
    let (answer, answered) = oneshot::channel();
    {
        let mut entries = pending();
        let timer_id = id.clone();
        let timer = clock::after(Duration::from_millis(remaining), move || {
            if let Some(p) = take(host, &timer_id) {
                let _ = p.answer.send(PairingOutcome::Refused("timeout"));
            }
        });
        entries.push(Pending {
            visit,
            timer,
            answer,
        });
    }
    Some(answered)
}

/// Tests inject a visit with a controlled clock and answer it on the wire.
fn request(call: Call) -> Answer {
    let visit: Visit = match call.params() {
        Ok(visit) => visit,
        Err(error) => return at_once(Err(error)),
    };
    let host = visit.host;
    let id = visit.request.id.clone();
    let Some(mut answered) = install(visit) else {
        return at_once(Reply::json(
            &json!({"approved": false, "reason": "timeout"}),
        ));
    };
    Box::pin(async move {
        let answer = tokio::select! {
            answer = &mut answered => answer,
            () = call.scope.on_cancel() => {
                drop(take(host, &id));
                answered.await
            }
        };
        Reply::json(
            &match answer.unwrap_or(PairingOutcome::Refused("declined")) {
                PairingOutcome::Approved { grants } => json!({"approved":true, "grants":grants}),
                PairingOutcome::Refused(reason) => json!({"approved":false, "reason":reason}),
            },
        )
    })
}

/// A dropped handshake or phone visit releases its prompt, too.
struct Waiting(u64, String);

impl Drop for Waiting {
    fn drop(&mut self) {
        drop(take(self.0, &self.1));
    }
}

/// The two kinds of first contact share one 60 s desktop approval, including the first-answer rule.
/// A test desktop receives only the prompt as an event and answers through the same queue.
pub(crate) async fn confirm(
    host: u64,
    details: PairingDetails,
    computer: bool,
    test_desktop: Option<&Events>,
) -> PairingOutcome {
    let declined = PairingOutcome::Refused("declined");
    let Some(id) = super::uuid() else {
        return declined;
    };
    let deadline_ms = clock::now_ms().saturating_add(60_000);
    let mut fields = Map::new();
    if computer {
        fields.insert("kind".into(), "computer".into());
    }
    fields.insert("name".into(), details.name.into());
    fields.insert("userAgent".into(), details.user_agent.into());
    fields.insert("tailscaleLogin".into(), details.tailscale_login.into());
    fields.insert("ip".into(), details.ip.into());
    fields.insert("expiresAt".into(), deadline_ms.into());
    let request = Request {
        id: id.clone(),
        grants: DEFAULT_GRANTS.iter().map(|g| (*g).to_owned()).collect(),
        details: fields,
    };
    let prompt = json!(request);
    let Some(answered) = install(Visit {
        host,
        request,
        deadline_ms,
    }) else {
        return PairingOutcome::Refused("timeout");
    };
    let _waiting = Waiting(host, id);
    // Stop may have already drained this host while the phone waited for whois.
    if !computer && !super::host::listening(host) {
        return declined;
    }
    if let Some(events) = test_desktop {
        events.send(
            "web.pairing.requested",
            &json!({"host":host,"request":prompt}),
        );
    } else {
        momo_base::ipc::pages::broadcast("mobile-web:pairing-request", prompt);
    }
    answered.await.unwrap_or(declined)
}

#[derive(Deserialize)]
struct Response {
    host: u64,
    id: String,
    approve: bool,
    grants: Option<Vec<String>>,
}

fn respond(call: Call) -> Result<Reply, Fault> {
    let response: Response = call.params()?;
    Reply::json(&answer(
        response.host,
        &response.id,
        response.approve,
        response.grants.as_deref(),
    ))
}

pub(super) fn answer(host: u64, id: &str, approve: bool, grants: Option<&[String]>) -> bool {
    let Some(entry) = take(host, id) else {
        return false;
    };
    let expired = clock::now_ms() >= entry.visit.deadline_ms;
    let outcome = if expired {
        PairingOutcome::Refused("timeout")
    } else if approve {
        let grants = grants.unwrap_or(&entry.visit.request.grants);
        PairingOutcome::Approved {
            grants: sanitize_grants(grants),
        }
    } else {
        PairingOutcome::Refused("declined")
    };
    entry.answer.send(outcome).is_ok() && !expired
}

#[derive(Deserialize)]
struct Host {
    host: u64,
}

fn list(call: Call) -> Result<Reply, Fault> {
    let Host { host } = call.params()?;
    let now = clock::now_ms();
    let entries = pending();
    let requests: Vec<_> = entries
        .iter()
        .filter(|p| p.visit.host == host && now < p.visit.deadline_ms)
        .map(|p| &p.visit.request)
        .collect();
    Reply::json(&requests)
}

pub(super) fn decline_all(host: u64) {
    pending().retain(|p| {
        if p.visit.host != host {
            return true;
        }
        p.timer.cancel();
        false
    });
}

pub(super) fn register(registry: &mut Registry) {
    registry.add("web.pairing.request", request);
    registry.add("web.pairing.respond", |call| at_once(respond(call)));
    registry.add("web.pairing.pending", |call| at_once(list(call)));
}
