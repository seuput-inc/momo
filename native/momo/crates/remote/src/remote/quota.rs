//! Host-side quota for a paired computer or web device. Limits stay on the pairing record. A locked device file
//! commits a reservation and its weighted daily count before main may dispatch; the JSON writer only projects
//! committed usage for the existing device lists. Old device files seed the ledger on the first change.
//!
//! `reserve {deviceId, requests, reservationId, attemptId}`: the same hub attempt can recover a lost answer;
//! a new dispatch attempt with the same logical ID is refused, even after midnight or a refund. Only the host
//! makes an attempt ID. Weight zero records schedule ingress without spending requests or checking daily limits.
//! `refund {deviceId, reservationId}` releases the stored charge once. `record`, `view` and `setLimits` are unchanged.

mod ledger;

use momo_base::relock::Relock;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Map, Value, json};

use super::store::{self, Store};
use crate::hub::{Kind, Outcome, params};
use crate::server::Fault;
use crate::web::devices::Patch;
use crate::web::store::FileDevices;

pub const KIND: Kind = Kind {
    name: "quota",
    open,
    call,
    close: |id| {
        INSTANCES.relock().remove(&id);
    },
};

struct Quota {
    records: Records,
    path: PathBuf,
}

enum Records {
    Peers(Arc<Mutex<Store>>),
    Web(Arc<FileDevices>),
}

static INSTANCES: LazyLock<Mutex<HashMap<u64, Arc<Quota>>>> = LazyLock::new(Mutex::default);

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Which {
    Peers,
    Web,
}

impl Which {
    fn file(self) -> &'static str {
        match self {
            Self::Peers => "remote-quota",
            Self::Web => "web-quota",
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Opts {
    store: Which,
    user_data: PathBuf,
}

fn open(id: u64, opts: &RawValue, _: crate::hub::Out) -> Result<(), Fault> {
    let opts: Opts = params(opts)?;
    INSTANCES
        .relock()
        .insert(id, Arc::new(Quota::new(opts.store, &opts.user_data)));
    Ok(())
}

/// `{day, requests, tokens}` as stored.
#[derive(Debug)]
struct Usage {
    day: String,
    requests: u64,
    tokens: u64,
}

impl Usage {
    fn from_json(value: Option<&Value>) -> Option<Usage> {
        let value = value?;
        Some(Usage {
            day: value.get("day")?.as_str()?.to_owned(),
            requests: count(value.get("requests")),
            tokens: count(value.get("tokens")),
        })
    }

    fn json(&self) -> Value {
        json!({ "day": self.day, "requests": self.requests, "tokens": self.tokens })
    }
}

fn count(value: Option<&Value>) -> u64 {
    value
        .and_then(Value::as_f64)
        .map_or(0, |n| n.max(0.0) as u64)
}

/// `{requestsPerDay?, tokensPerDay?}`: whole numbers, as main's payload check (`PeerLimitsPayload`) lets through.
#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Limits {
    requests_per_day: Option<u64>,
    tokens_per_day: Option<u64>,
}

impl Limits {
    /// The record's change: these limits, or none when neither is set.
    fn patch(self) -> Patch {
        let none = self.requests_per_day.is_none() && self.tokens_per_day.is_none();
        Patch {
            limits: Some((!none).then(|| self.json())),
            usage: None,
        }
    }

    fn json(self) -> Value {
        let mut limits = Map::new();
        if let Some(requests) = self.requests_per_day {
            limits.insert("requestsPerDay".into(), json!(requests));
        }
        if let Some(tokens) = self.tokens_per_day {
            limits.insert("tokensPerDay".into(), json!(tokens));
        }
        Value::Object(limits)
    }
}

/// A device's record as the rules read it.
struct Record {
    pairing: f64,
    limits: Limits,
    usage: Option<Usage>,
}

impl Record {
    fn new(pairing: f64, limits: Option<&Value>, usage: Option<&Value>) -> Self {
        Self {
            pairing,
            limits: limits
                .and_then(|v| Limits::deserialize(v).ok())
                .unwrap_or_default(),
            usage: Usage::from_json(usage),
        }
    }
}

impl Records {
    /// `apply` on `device`'s record (its pairing time, limits and usage); None for a device not paired.
    fn edit(
        &self,
        device: &str,
        apply: impl FnOnce(f64, Option<&Value>, Option<&Value>) -> Result<(Value, Patch), Fault>,
    ) -> Result<Option<Value>, Fault> {
        match self {
            Records::Peers(peers) => {
                let result = peers.relock().edit_quota(device, apply)?;
                if result.as_ref().is_some_and(|(_, changed)| *changed) {
                    store::save_later(peers);
                }
                Ok(result.map(|(answer, _)| answer))
            }
            Records::Web(devices) => devices.edit_quota(device, apply),
        }
    }
}

/// `Number.MAX_SAFE_INTEGER`: the largest limit `PeerLimitsPayload` let through.
const MAX_LIMIT: f64 = 9_007_199_254_740_991.0;

/// `PeerLimitsPayload` (was devices.ts'): `{deviceId, limits: {requestsPerDay?, tokensPerDay?}}`, the id a non-empty
/// string and each limit, when there, a whole number from 0 to `Number.MAX_SAFE_INTEGER`. Other keys are ignored.
fn peer_limits(payload: &Value) -> Option<(String, Limits)> {
    let device = payload
        .get("deviceId")?
        .as_str()
        .filter(|id| !id.is_empty())?;
    let limits = payload.get("limits")?.as_object()?;
    let limit = |key: &str| -> Result<Option<u64>, ()> {
        match limits.get(key) {
            None => Ok(None),
            Some(value) => {
                let n = value.as_f64().ok_or(())?;
                if n.fract() != 0.0 || !(0.0..=MAX_LIMIT).contains(&n) {
                    return Err(());
                }
                Ok(Some(n as u64))
            }
        }
    };
    Some((
        device.to_owned(),
        Limits {
            requests_per_day: limit("requestsPerDay").ok()?,
            tokens_per_day: limit("tokensPerDay").ok()?,
        },
    ))
}

/// `remote:set-peer-limits` (was `RemoteDevices.setPeerLimits`, asked through main's former `remote.ipcPort`): a paired
/// computer's daily model-use limits (D65) on its record in `peers`, the devices instance's store and the quota's;
/// `{}` removes them. Answers the device's id; `remote_unknown_device` for a bad payload or a device not paired.
pub fn set_peer_limits(peers: &Arc<Mutex<Store>>, payload: &Value) -> Result<String, Fault> {
    let (device, limits) = peer_limits(payload)
        .ok_or_else(|| Fault::new("remote_unknown_device", "Invalid device limits"))?;
    Records::Peers(Arc::clone(peers))
        .edit(&device, |_, _, _| Ok((json!(true), limits.patch())))?
        .ok_or_else(|| Fault::new("remote_unknown_device", "Unknown device"))?;
    Ok(device)
}

impl Quota {
    fn new(which: Which, dir: &Path) -> Self {
        let records = match which {
            Which::Peers => Records::Peers(store::open(dir, store::Kind::Peers)),
            Which::Web => Records::Web(FileDevices::open(dir)),
        };
        Self {
            records,
            path: dir.join(which.file()),
        }
    }

    fn run(&self, device: &str, action: Action<'_>, day: &str) -> Result<Value, Fault> {
        let apply = |pairing, limits: Option<&Value>, usage: Option<&Value>| {
            if let Action::SetLimits(new) = action {
                return Ok((json!(true), new.patch()));
            }
            let record = Record::new(pairing, limits, usage);
            ledger::apply(&ledger_path(&self.path, device), record, action, day)
        };
        let result = self.records.edit(device, apply)?;
        match (result, action) {
            (Some(answer), _) => Ok(answer),
            (None, Action::Reserve { .. }) => {
                Err(Fault::new("unknown_device", "Device is not paired"))
            }
            (None, Action::SetLimits(_)) => Ok(Value::Bool(false)),
            (None, _) => Ok(Value::Null),
        }
    }
}

/// Read the ledger for each captured pairing generation. Keep the same local day for
/// every row, including when midnight passes while this snapshot is being read.
pub(super) fn peer_views(dir: &Path, peers: &[Map<String, Value>]) -> Result<Vec<Value>, Fault> {
    let path = dir.join(Which::Peers.file());
    let day = today();
    peers
        .iter()
        .map(|peer| {
            let id = peer["deviceId"].as_str().unwrap_or_default();
            let pairing = peer
                .get("pairedAt")
                .and_then(Value::as_f64)
                .ok_or_else(|| Fault::new("unknown_device", "Missing pairing generation"))?;
            let record = Record::new(pairing, peer.get("limits"), peer.get("usage"));
            ledger::apply(&ledger_path(&path, id), record, Action::View, &day).map(|(view, _)| view)
        })
        .collect()
}

/// What the peers' quota rows in Settings are read from, without reading a ledger: the local day and each peer's ledger
/// file as the file system tells it (size, change time; none while there is no ledger). The devices' 15 s poll pushes
/// the state again only when this or the state changed (`Devices::tell_changed`, #757).
#[derive(Debug, PartialEq)]
pub(super) struct UsageStamp {
    day: String,
    ledgers: Vec<Option<(u64, Option<std::time::SystemTime>)>>,
}

pub(super) fn peer_usage_stamp(dir: &Path, peers: &[Map<String, Value>]) -> UsageStamp {
    let path = dir.join(Which::Peers.file());
    let ledgers = peers
        .iter()
        .map(|peer| {
            let id = peer["deviceId"].as_str().unwrap_or_default();
            let meta = std::fs::metadata(ledger_path(&path, id)).ok()?;
            Some((meta.len(), meta.modified().ok()))
        })
        .collect();
    UsageStamp {
        day: today(),
        ledgers,
    }
}

/// Settings uses the same journal and day boundary as a web quota reservation.
pub(crate) fn web_view(dir: &Path, id: &str) -> Result<Value, Fault> {
    Quota::new(Which::Web, dir).run(id, Action::View, &today())
}

pub(crate) fn set_web_limits(
    dir: &Path,
    id: &str,
    requests_per_day: Option<u64>,
    tokens_per_day: Option<u64>,
) -> Result<(), Fault> {
    Quota::new(Which::Web, dir).run(
        id,
        Action::SetLimits(Limits {
            requests_per_day,
            tokens_per_day,
        }),
        &today(),
    )?;
    Ok(())
}

/// A device id is not a file name, even on a case-insensitive file system.
fn ledger_path(dir: &Path, device: &str) -> PathBuf {
    dir.join(crate::sha256_hex(device.as_bytes()))
        .with_extension("json")
}

/// Recover the public projection when the core stopped after committing the private ledger.
pub fn restore_usage(file: &Path, which: Which, rows: &mut [Value], paired_at: &str) {
    if rows.is_empty() {
        return;
    }
    let path = file.with_file_name(which.file());
    for row in rows {
        if let (Some(id), Some(pairing)) = (row["deviceId"].as_str(), row[paired_at].as_f64())
            && let Ok(Some(usage)) = ledger::latest(&ledger_path(&path, id), pairing)
            && row["usage"]["day"]
                .as_str()
                .is_none_or(|stored| stored <= usage.day.as_str())
        {
            row["usage"] = usage.json();
        }
    }
}

/// `YYYY-MM-DD` of now in this computer's time zone (UTC when the system cannot say; the schedules' day).
fn today() -> String {
    let ms = crate::clock::now_ms();
    match crate::sys::local_day(ms as i64 / 1000) {
        Some((year, month, day)) => format!("{year}-{month:02}-{day:02}"),
        // `iso` is UTC's: its date is the day a zone the system cannot name reads as.
        None => crate::clock::iso(ms)[..10].to_owned(),
    }
}

fn refusal(
    limits: Limits,
    requests_used: u64,
    tokens_used: u64,
    requests: u64,
) -> Option<&'static str> {
    if limits
        .requests_per_day
        .is_some_and(|limit| requests_used.saturating_add(requests) > limit)
    {
        return Some("requests");
    }
    if limits
        .tokens_per_day
        .is_some_and(|limit| tokens_used >= limit)
    {
        return Some("tokens");
    }
    None
}

#[derive(Clone, Copy)]
enum Action<'a> {
    Reserve {
        id: &'a str,
        attempt: &'a str,
        requests: u64,
    },
    Refund {
        id: &'a str,
    },
    Record {
        requests: u64,
        tokens: u64,
    },
    SetLimits(Limits),
    View,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Args {
    device_id: String,
    #[serde(default)]
    requests: Option<u64>,
    #[serde(default)]
    tokens: Option<u64>,
    #[serde(default)]
    reservation_id: Option<String>,
    #[serde(default)]
    attempt_id: Option<String>,
    #[serde(default)]
    limits: Option<Limits>,
}

fn required_id<'a>(id: Option<&'a str>, name: &str) -> Result<&'a str, Fault> {
    id.filter(|id| !id.is_empty() && id.len() <= 256)
        .ok_or_else(|| Fault::new("invalid_params", format!("{name} must have 1 to 256 bytes")))
}

/// Native schedule and paired-page admissions share the hosted ledger. The caller
/// can supply a logical request ID, never the attempt that can replay an admission.
pub fn reserve(
    dir: &Path,
    which: Which,
    device: &str,
    id: &str,
    requests: u64,
) -> Result<Value, Fault> {
    let mut bytes = [0u8; 16];
    crate::sys::random(&mut bytes).map_err(Fault::io)?;
    let attempt = momo_base::hex(&bytes);
    let id = required_id(Some(id), "reservationId")?;
    Quota::new(which, dir).run(
        device,
        Action::Reserve {
            id,
            attempt: &attempt,
            requests,
        },
        &today(),
    )
}

pub fn refund(dir: &Path, which: Which, device: &str, id: &str) -> Result<Value, Fault> {
    Quota::new(which, dir).run(device, Action::Refund { id }, &today())
}

pub fn reply_tokens(events: &Value) -> u64 {
    events
        .as_array()
        .into_iter()
        .flatten()
        .filter(|event| event["type"] == "message_end" && event["message"]["role"] == "assistant")
        .filter_map(|event| event["message"]["usage"]["totalTokens"].as_u64())
        .fold(0, u64::saturating_add)
}

pub fn record_tokens(dir: &Path, which: Which, device: &str, tokens: u64) -> Result<Value, Fault> {
    Quota::new(which, dir).run(
        device,
        Action::Record {
            requests: 0,
            tokens,
        },
        &today(),
    )
}

/// A ledger call locks, reads, writes and syncs files, so it runs on the blocking pool and the hub thread answers it
/// later (#757); main waits for each call as before.
fn call(id: u64, method: &str, raw: &RawValue) -> Outcome {
    let opened = || -> Result<(Arc<Quota>, Args), Fault> {
        let quota = INSTANCES
            .relock()
            .get(&id)
            .cloned()
            .ok_or_else(|| Fault::new("no_instance", "No such quota instance"))?;
        Ok((quota, params(raw)?))
    };
    let (quota, args) = match opened() {
        Ok(opened) => opened,
        Err(fault) => return Outcome::Now(Err(fault)),
    };
    let method = method.to_owned();
    Outcome::Later(Box::pin(async move {
        tokio::task::spawn_blocking(move || run_call(&quota, &method, &args))
            .await
            .map_err(Fault::internal)?
    }))
}

fn run_call(quota: &Quota, method: &str, args: &Args) -> Result<Value, Fault> {
    let action = match method {
        "reserve" => Action::Reserve {
            id: required_id(args.reservation_id.as_deref(), "reservationId")?,
            attempt: required_id(args.attempt_id.as_deref(), "attemptId")?,
            requests: args.requests.ok_or_else(|| {
                Fault::new("invalid_params", "a reservation needs a request count")
            })?,
        },
        "refund" => Action::Refund {
            id: required_id(args.reservation_id.as_deref(), "reservationId")?,
        },
        "record" => Action::Record {
            requests: args.requests.unwrap_or(0),
            tokens: args.tokens.unwrap_or(0),
        },
        "setLimits" => Action::SetLimits(args.limits.unwrap_or_default()),
        "view" => Action::View,
        _ => return Err(Fault::new("no_method", format!("quota has no {method}"))),
    };
    quota.run(&args.device_id, action, &today())
}

#[cfg(test)]
mod tests;
