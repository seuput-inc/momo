//! The desktop Settings actions share the edge's stores, router and pending approvals even while HTTP is off.
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use momo_base::relock::Relock;
use serde::Deserialize;
use serde_json::{Value, json};

use super::devices::{BlockScope, DEFAULT_GRANTS};
use super::store::{Stores, stores};
use super::{pairing, router};
use crate::ipc::{Handled, IpcContext};
use crate::remote::quota;
use crate::server::{Events, Fault, Registry, Reply, at_once};
use tokio::sync::watch;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Settings {
    host: u64,
    user_data: PathBuf,
    /// The page's WEB_GRANT_PRESETS; the same names appear on Settings rows and in its approval dialog.
    presets: BTreeMap<String, Vec<String>>,
    test_push: TestPush,
}

#[derive(Deserialize)]
struct TestPush {
    fallback: String,
    title: Words,
    body: Words,
}

#[derive(Deserialize)]
struct Words {
    en: String,
    ko: String,
}

impl Words {
    fn in_language(&self, language: &str) -> &str {
        if language == "ko" { &self.ko } else { &self.en }
    }
}

struct Active {
    settings: Arc<Settings>,
    owner: Events,
    refresh: watch::Sender<()>,
}

static ACTIVE: Mutex<Option<Active>> = Mutex::new(None);

/// Computer sharing uses the same approval queue even with the HTTP listener off.
/// An old service must not consult a new profile or send it an approval.
pub(crate) fn owner_host(dir: &std::path::Path, owner: &Events) -> Option<u64> {
    ACTIVE
        .relock()
        .as_ref()
        .filter(|a| a.settings.user_data == dir && a.owner.same_output(owner))
        .map(|a| a.settings.host)
}

fn active() -> Result<Arc<Settings>, Fault> {
    ACTIVE
        .relock()
        .as_ref()
        .filter(|a| a.owner.same_output(&a.owner))
        .map(|a| a.settings.clone())
        .ok_or_else(|| Fault::new("web_host_unavailable", "Web host service is not connected"))
}

#[derive(Deserialize)]
struct Close {
    host: u64,
}

pub(super) fn register(registry: &mut Registry) {
    registry.add("web.settings.open", |call| {
        at_once((|| {
            let settings = Arc::new(call.params::<Settings>()?);
            let mut active = ACTIVE.relock();
            if active.as_ref().is_none_or(|a| {
                a.settings.host != settings.host || !a.owner.same_output(&call.events)
            }) {
                let (refresh, changes) = watch::channel(());
                refresh.send_replace(());
                tokio::spawn(publish(settings.clone(), changes));
                *active = Some(Active {
                    settings,
                    owner: call.events,
                    refresh,
                });
            }
            Reply::json(&Value::Null)
        })())
    });
    registry.add_push("web.settings.close", |call| {
        let Ok(close) = serde_json::from_str::<Close>(call.params.get()) else {
            return;
        };
        let mut active = ACTIVE.relock();
        if active
            .as_ref()
            .is_some_and(|a| a.settings.host == close.host && a.owner.same_output(&call.events))
        {
            active.take();
        }
    });
}

fn refresh(matches: impl FnOnce(&Settings) -> bool) {
    if let Some(active) = ACTIVE.relock().as_ref()
        && active.owner.same_output(&active.owner)
        && matches(&active.settings)
    {
        active.refresh.send_replace(());
    }
}

pub(super) fn store_changed(dir: &std::path::Path) {
    refresh(|settings| settings.user_data == dir);
}

pub(super) fn connections_changed(host: u64) {
    refresh(|settings| settings.host == host);
}

/// One list read at a time. A newer change during its journal reads supersedes that broadcast.
async fn publish(settings: Arc<Settings>, mut changes: watch::Receiver<()>) {
    while changes.changed().await.is_ok() {
        let settings = settings.clone();
        let rows = tokio::task::spawn_blocking(move || settings.devices()).await;
        if matches!(changes.has_changed(), Ok(false)) {
            match rows {
                Ok(Ok(rows)) => {
                    momo_base::ipc::pages::broadcast("mobile-web:devices-changed", rows)
                }
                Ok(Err(fault)) => eprintln!("momo-core: web device list: {}", fault.message),
                Err(error) => eprintln!("momo-core: web device list: {error}"),
            }
        }
    }
}

impl Settings {
    fn devices(&self) -> Result<Value, Fault> {
        let router = router::host_of(self.host);
        let mut rows = Vec::new();
        for device in stores(&self.user_data).devices.devices() {
            let quota = quota::web_view(&self.user_data, &device.device_id)?;
            if quota.is_null() {
                continue; // The device was revoked since the list was read.
            }
            let held: std::collections::HashSet<_> = device.grants.iter().collect();
            let tier = self
                .presets
                .iter()
                .find(|(_, preset)| {
                    preset.len() == held.len() && preset.iter().all(|g| held.contains(g))
                })
                .map_or("custom", |(name, _)| name);
            rows.push(json!({
                "id": device.device_id,
                "name": device.name,
                "userAgent": device.user_agent,
                "tailscaleLogin": device.tailscale_login,
                "createdAt": device.created_at,
                "lastSeenAt": device.last_seen_at,
                "connected": router.as_ref().is_some_and(|host| host.count(&device.device_id) > 0),
                "grants": device.grants,
                "tier": tier,
                "limits": quota["limits"],
                "usage": quota["usage"],
                "blockScope": if device.node_id.as_deref().is_some_and(|s| !s.is_empty()) { "node" } else { "login" }
            }));
        }
        Ok(Value::Array(rows))
    }
}

fn invalid() -> Fault {
    Fault::new("invalid_params", "Invalid Mobile web settings request")
}

fn text(value: Option<&Value>, max: usize) -> Result<&str, Fault> {
    value
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.encode_utf16().count() <= max)
        .ok_or_else(invalid)
}

fn grants(value: Option<&Value>) -> Result<Vec<String>, Fault> {
    let values = value
        .and_then(Value::as_array)
        .filter(|a| a.len() <= DEFAULT_GRANTS.len())
        .ok_or_else(invalid)?;
    values
        .iter()
        .map(|v| {
            v.as_str()
                .filter(|s| DEFAULT_GRANTS.contains(s))
                .map(str::to_owned)
                .ok_or_else(invalid)
        })
        .collect()
}

fn block(stores: &Stores, id: &str) {
    let Some(device) = stores.devices.get(id) else {
        return;
    };
    let scope_key = device
        .node_id
        .as_ref()
        .map(|key| (BlockScope::Node, key))
        .or_else(|| {
            device
                .tailscale_login
                .as_ref()
                .map(|key| (BlockScope::Login, key))
        });
    if let Some((scope, key)) = scope_key {
        stores.blocks.apply(None, |book| {
            (
                book.add(
                    scope,
                    key,
                    &device.name,
                    device.tailscale_login.clone(),
                    crate::clock::now_ms().into(),
                ),
                true,
            )
        });
        let login = device.tailscale_login.as_deref().map(str::to_lowercase);
        for other in stores.devices.devices() {
            let matches = match scope {
                BlockScope::Node => other.node_id == device.node_id,
                BlockScope::Login => {
                    other.tailscale_login.as_deref().map(str::to_lowercase) == login
                }
            };
            if matches {
                stores
                    .devices
                    .apply(None, |book| book.revoke(&other.device_id));
            }
        }
    } else {
        stores.devices.apply(None, |book| book.revoke(id));
    }
}

/// Do the in-memory edit in the calling lane's order. The journal read runs off-thread.
fn devices(edit: impl FnOnce(&Settings, &Stores) -> Result<(), Fault>) -> Handled {
    let prepared = active().and_then(|settings| {
        edit(&settings, &stores(&settings.user_data))?;
        Ok(settings)
    });
    Box::pin(async move {
        let settings = prepared?;
        let rows = tokio::task::spawn_blocking(move || settings.devices())
            .await
            .map_err(Fault::internal)??;
        Ok(Some(rows))
    })
}

/// Only the authenticated page selects the recipient. The explicit test ignores visibility,
/// categories and presence; the endpoint comparison protects a subscription renewed during delivery.
pub fn ipc_web_push_test(ctx: IpcContext, _: Vec<Value>) -> Handled {
    Box::pin(async move {
        let Some((settings, id)) = active().ok().zip(ctx.caller.device_id) else {
            return Ok(Some(json!("none")));
        };
        let labels = &settings.test_push;
        let file = settings.user_data.join("prefs.json");
        let pref = crate::hooks::pref(&file.to_string_lossy(), "language");
        let lang = pref
            .as_ref()
            .and_then(Value::as_str)
            .filter(|lang| matches!(*lang, "en" | "ko"))
            .unwrap_or(&labels.fallback);
        let payload = json!({
            "v": 1, "kind": "completion", "title": labels.title.in_language(lang), "body": labels.body.in_language(lang), "tag": "test"
        });
        let outcome = super::push::test_push(&settings.user_data, &id, payload).await;
        Ok(Some(json!(outcome)))
    })
}

pub fn ipc_devices_list(_: IpcContext, _: Vec<Value>) -> Handled {
    devices(|_, _| Ok(()))
}
pub fn ipc_blocks_list(_: IpcContext, _: Vec<Value>) -> Handled {
    let rows = active().map(|settings| Value::Array(stores(&settings.user_data).blocks.records()));
    Box::pin(async move { rows.map(Some) })
}
pub fn ipc_blocks_remove(_: IpcContext, args: Vec<Value>) -> Handled {
    let removed = active().and_then(|settings| {
        let stores = stores(&settings.user_data);
        let id = text(args.first(), 400)?;
        stores.blocks.apply(None, |book| ((), book.remove(id)));
        Ok(Value::Array(stores.blocks.records()))
    });
    Box::pin(async move { removed.map(Some) })
}

pub fn ipc_devices_revoke(_: IpcContext, args: Vec<Value>) -> Handled {
    devices(move |_, stores| {
        block(stores, text(args.first(), 128)?);
        Ok(())
    })
}
pub fn ipc_devices_rename(_: IpcContext, args: Vec<Value>) -> Handled {
    devices(move |_, stores| {
        let id = text(args.first(), 128)?;
        let name = text(args.get(1), 200)?;
        stores.devices.apply(None, |book| book.rename(id, name));
        Ok(())
    })
}
pub fn ipc_devices_set_grants(_: IpcContext, args: Vec<Value>) -> Handled {
    devices(move |_, stores| {
        let id = text(args.first(), 128)?;
        let grants = grants(args.get(1))?;
        stores
            .devices
            .apply(None, |book| book.set_grants(id, &grants));
        Ok(())
    })
}
pub fn ipc_devices_set_limits(_: IpcContext, args: Vec<Value>) -> Handled {
    devices(move |settings, _| {
        let id = text(args.first(), 128)?;
        let limits = args.get(1).and_then(Value::as_object).ok_or_else(invalid)?;
        let count = |key| {
            limits
                .get(key)
                .map(|v| {
                    v.as_f64()
                        .filter(|n| n.fract() == 0.0 && (0.0..9_007_199_254_740_992.0).contains(n))
                        .map(|n| n as u64)
                        .ok_or_else(invalid)
                })
                .transpose()
        };
        quota::set_web_limits(
            &settings.user_data,
            id,
            count("requestsPerDay")?,
            count("tokensPerDay")?,
        )?;
        Ok(())
    })
}
pub fn ipc_pairing_respond(_: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let settings = active()?;
        let response = args.first().ok_or_else(invalid)?;
        let id = text(response.get("id"), usize::MAX)?;
        let approve = response
            .get("approve")
            .and_then(Value::as_bool)
            .ok_or_else(invalid)?;
        let grants = response
            .get("grants")
            .map(|value| grants(Some(value)))
            .transpose()?;
        pairing::answer(settings.host, id, approve, grants.as_deref());
        Ok(None)
    })
}
