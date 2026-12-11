//! The paired reports and the decision to admit a notice to the phone's batch run under one lock.
//! Both wire handlers finish their mutation in the reader, before the next frame is dispatched.
use super::{
    batch::{self, Action, Batches, Device, Effects, Labels},
    presence::Presence,
    push, router, store,
};
use crate::server::{Call, Fault, PushCall, Registry, Reply, at_once};
use momo_base::{clock, relock::Relock};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex},
};

#[derive(Default)]
struct Profile {
    presence: Presence,
    sink: Option<Sink>,
}

struct Sink {
    batches: Batches,
    timers: HashMap<String, (clock::Timer, Arc<()>)>,
    config: Config,
}

impl Drop for Sink {
    fn drop(&mut self) {
        for (timer, _) in self.timers.values() {
            timer.cancel();
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Config {
    host: Option<u64>,
    en: Labels,
    ko: Labels,
    fallback: String,
}

impl Config {
    fn labels(&self, language: &str) -> &Labels {
        if language == "ko" { &self.ko } else { &self.en }
    }
}

static PROFILES: LazyLock<Mutex<HashMap<PathBuf, Profile>>> = LazyLock::new(Mutex::default);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Report {
    user_data: PathBuf,
    device_id: String,
    away: Option<bool>,
}

fn report(push: PushCall) {
    if let Ok(r) = serde_json::from_str::<Report>(push.params.get()) {
        PROFILES
            .relock()
            .entry(r.user_data)
            .or_default()
            .presence
            .update(r.device_id, r.away, clock::now_ms());
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Step {
    user_data: PathBuf,
    config: Option<Config>,
    action: Action,
    local_away: Option<bool>,
    #[serde(default)]
    muted: bool,
    language: String,
    // An injected transport observes the exact effects before any I/O; production reads the native stores.
    devices: Option<Vec<Device>>,
}

fn devices(folder: &Path, host: Option<u64>) -> Vec<Device> {
    let visible = host.map(router::visible_devices).unwrap_or_default();
    store::stores(folder).devices.push_devices(&visible)
}

fn dispatch(folder: &Path, effects: Effects) {
    for send in effects.sends {
        let Some(subscription) = send.subscription else {
            continue;
        };
        push::send_notice(
            folder,
            &send.device_id,
            subscription,
            send.payload,
            send.options.ttl,
            send.options.urgency,
        );
    }
}

fn expire(folder: &Path, id: String, ticket: &Arc<()>) {
    let mut profiles = PROFILES.relock();
    let Some(sink) = profiles.get_mut(folder).and_then(|p| p.sink.as_mut()) else {
        return;
    };
    if !sink
        .timers
        .get(&id)
        .is_some_and(|(_, current)| Arc::ptr_eq(current, ticket))
    {
        return;
    }
    sink.timers.remove(&id);
    let pref = crate::hooks::pref(&folder.join("prefs.json").to_string_lossy(), "language");
    let language = pref
        .as_ref()
        .and_then(Value::as_str)
        .filter(|s| matches!(*s, "ko" | "en"))
        .unwrap_or(&sink.config.fallback);
    let effects = sink.batches.apply(
        Action::Flush { device_id: id },
        &devices(folder, sink.config.host),
        true,
        sink.config.labels(language),
    );
    dispatch(folder, effects);
}

fn step(call: Call) -> Result<Reply, Fault> {
    let step: Step = call.params()?;
    let mut profiles = PROFILES.relock();
    let profile = profiles.entry(step.user_data.clone()).or_default();
    if matches!(step.action, Action::Dispose) {
        profile.sink = None;
        return Reply::json(&Effects::default());
    }
    if let Some(config) = step.config {
        profile.sink = Some(Sink {
            config,
            batches: Batches::default(),
            timers: HashMap::new(),
        });
    }
    let sink = profile
        .sink
        .as_mut()
        .ok_or_else(|| Fault::new("push_closed", "The notification sink has not opened"))?;
    let may_feed =
        profile.presence.away(step.local_away, clock::now_ms()) != Some(false) && !step.muted;
    let captured = step.devices.is_some();
    let devices = step
        .devices
        .unwrap_or_else(|| devices(&step.user_data, sink.config.host));
    let effects = sink.batches.apply(
        step.action,
        &devices,
        may_feed,
        sink.config.labels(&step.language),
    );
    if captured {
        return Reply::json(&effects);
    }
    for id in &effects.cancel {
        if let Some((timer, _)) = sink.timers.remove(id) {
            timer.cancel()
        }
    }
    for id in &effects.start {
        let folder = step.user_data.clone();
        let device = id.clone();
        let ticket = Arc::new(());
        let theirs = ticket.clone();
        let timer = clock::after(batch::WINDOW, move || expire(&folder, device, &theirs));
        sink.timers.insert(id.clone(), (timer, ticket));
    }
    dispatch(&step.user_data, effects);
    Reply::json(&Effects::default())
}

pub(super) fn register(registry: &mut Registry) {
    registry.add_push("push.presence", report);
    registry.add("push.notice", |call| at_once(step(call)));
}
