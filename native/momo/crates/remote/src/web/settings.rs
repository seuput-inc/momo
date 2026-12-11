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
use crate::ports::Port;
use crate::remote::quota;
use crate::server::{Fault, Registry, Reply, at_once};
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
    port: Arc<Port<Settings>>,
    refresh: watch::Sender<()>,
}

static ACTIVE: Mutex<Option<Active>> = Mutex::new(None);

fn active() -> Result<Arc<Port<Settings>>, Fault> {
    ACTIVE
        .relock()
        .as_ref()
        .map(|a| a.port.clone())
        .filter(|p| !p.is_closed())
        .ok_or_else(|| Fault::new("web_host_unavailable", "Web host service is not connected"))
}

#[derive(Deserialize)]
struct Open {
    port: u64,
    #[serde(flatten)]
    settings: Settings,
}

pub(super) fn register(registry: &mut Registry) {
    registry.add("web.hostIpcPort", |call| {
        at_once((|| {
            let Open { port, settings } = call.params()?;
            let mut active = ACTIVE.relock();
            if active
                .as_ref()
                .is_none_or(|a| a.port.id() != port || !a.port.serves(&call.events))
            {
                let port = Port::open(&call.events, port, settings)?;
                let (refresh, changes) = watch::channel(());
                refresh.send_replace(());
                tokio::spawn(publish(port.clone(), changes));
                if let Some(old) = active.replace(Active { port, refresh }) {
                    old.port.close();
                }
            }
            Reply::json(&Value::Null)
        })())
    });
}

fn refresh(matches: impl FnOnce(&Settings) -> bool) {
    if let Some(active) = ACTIVE.relock().as_ref()
        && !active.port.is_closed()
        && matches(&active.port.state())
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
async fn publish(port: Arc<Port<Settings>>, mut changes: watch::Receiver<()>) {
    while changes.changed().await.is_ok() && !port.is_closed() {
        let settings = port.state();
        let rows = tokio::task::spawn_blocking(move || settings.devices()).await;
        if !port.is_closed() && matches!(changes.has_changed(), Ok(false)) {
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
fn devices(edit: impl FnOnce(&Settings, &Stores) -> Result<(), Fault>, mutated: bool) -> Handled {
    let prepared = active().and_then(|port| {
        let settings = port.state();
        let stores = stores(&settings.user_data);
        edit(&settings, &stores)?;
        Ok((port, settings, stores))
    });
    Box::pin(async move {
        let (port, settings, stores) = prepared?;
        if mutated {
            observed(&port, &stores).await?;
        }
        let rows = tokio::task::spawn_blocking(move || settings.devices())
            .await
            .map_err(Fault::internal)??;
        Ok(Some(rows))
    })
}

/// The sharing gate and secondary grant checks read main's mirrors synchronously. Before the
/// desktop sees a successful edit both mirrors must include it, even across the separate shell link.
async fn observed(port: &Port<Settings>, stores: &Stores) -> Result<(), Fault> {
    port.ask_raw(
        "observed",
        &json!({"devices": stores.devices.version(), "blocks": stores.blocks.version()}),
    )
    .await?;
    Ok(())
}

/// Only the authenticated page selects the recipient. The explicit test ignores visibility,
/// categories and presence; the endpoint comparison protects a subscription renewed during delivery.
pub fn ipc_web_push_test(ctx: IpcContext, _: Vec<Value>) -> Handled {
    Box::pin(async move {
        let Some((port, id)) = active().ok().zip(ctx.caller.device_id) else {
            return Ok(Some(json!("none")));
        };
        let settings = port.state();
        let devices = &stores(&settings.user_data).devices;
        let Some(sub) = devices.get(&id).and_then(|d| d.push?.subscription) else {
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
        let endpoint = sub.endpoint.clone();
        let outcome = super::push::test_push(&settings.user_data, sub, payload).await;
        if outcome == "gone" {
            devices.apply(None, |book| book.forget_push(&id, &endpoint));
        }
        Ok(Some(json!(outcome)))
    })
}

pub fn ipc_devices_list(_: IpcContext, _: Vec<Value>) -> Handled {
    devices(|_, _| Ok(()), false)
}
pub fn ipc_blocks_list(_: IpcContext, _: Vec<Value>) -> Handled {
    let rows = active().map(|port| Value::Array(stores(&port.state().user_data).blocks.records()));
    Box::pin(async move { rows.map(Some) })
}
pub fn ipc_blocks_remove(_: IpcContext, args: Vec<Value>) -> Handled {
    let removed = active().and_then(|port| {
        let stores = stores(&port.state().user_data);
        let id = text(args.first(), 400)?;
        stores.blocks.apply(None, |book| ((), book.remove(id)));
        Ok((port, stores))
    });
    Box::pin(async move {
        let (port, stores) = removed?;
        observed(&port, &stores).await?;
        Ok(Some(Value::Array(stores.blocks.records())))
    })
}

pub fn ipc_devices_revoke(_: IpcContext, args: Vec<Value>) -> Handled {
    devices(
        move |_, stores| {
            block(stores, text(args.first(), 128)?);
            Ok(())
        },
        true,
    )
}
pub fn ipc_devices_rename(_: IpcContext, args: Vec<Value>) -> Handled {
    devices(
        move |_, stores| {
            let id = text(args.first(), 128)?;
            let name = text(args.get(1), 200)?;
            stores.devices.apply(None, |book| book.rename(id, name));
            Ok(())
        },
        true,
    )
}
pub fn ipc_devices_set_grants(_: IpcContext, args: Vec<Value>) -> Handled {
    devices(
        move |_, stores| {
            let id = text(args.first(), 128)?;
            let grants = grants(args.get(1))?;
            stores
                .devices
                .apply(None, |book| book.set_grants(id, &grants));
            Ok(())
        },
        true,
    )
}
pub fn ipc_devices_set_limits(_: IpcContext, args: Vec<Value>) -> Handled {
    devices(
        move |settings, _| {
            let id = text(args.first(), 128)?;
            let limits = args.get(1).and_then(Value::as_object).ok_or_else(invalid)?;
            let count = |key| {
                limits
                    .get(key)
                    .map(|v| {
                        v.as_f64()
                            .filter(|n| {
                                n.fract() == 0.0 && (0.0..9_007_199_254_740_992.0).contains(n)
                            })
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
        },
        true,
    )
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
        pairing::answer(settings.state().host, id, approve, grants.as_deref());
        Ok(None)
    })
}
