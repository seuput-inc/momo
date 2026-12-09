//! The sidebar's device section order, shared by the person's computers (was `RemoteDevices`'
//! `setDeviceSectionOrder`, `#deviceOrderChanged` and `#exchangeDeviceOrder` and `SharingCore`'s order store in
//! `src/main/remote/`). The instance keeps its ranks (`order.rs`) in `<userData>/sidebar-device-order.json` (key
//! `rows`, through `hooks`), reads them at open and tells the visible order in its state (`deviceSectionOrder`).
//!
//! - **Import.** A file without rows takes an older release's `sidebarFolds.deviceOrder` (main's `prefs.json`) once;
//!   rows that are there but malformed are left alone and nothing is imported.
//! - **Stored first.** A change is written before it is held, told or spread: a write that fails changes nothing.
//! - **Spread.** After a change every device connected here hears `sidebar.deviceOrder.changed` (no data: it
//!   exchanges again, authorized), and each online host this computer is connected to is exchanged with
//!   (`sidebar.deviceOrder.exchange` with this computer's rows → the host's merged rows, merged here). The computer
//!   the change came from is skipped.
//!
//! Methods: `remote.devices.setOrder {devices, arg}` (the window's order, as the channel below; a test rig runs two
//! computers' instances in one core), `remote.devices.mergeOrder {devices, from, rows}` → the rows held after (a device's exchange, served by
//! main's host after its authorization), `remote.devices.exchangeOrder {devices, host}` (a host link came up or said
//! its order changed). The window channel `remote:set-device-section-order` runs [`Devices::set_section_order`] on this
//! core's one instance.

use std::sync::Arc;

use futures_util::future::BoxFuture;
use momo_base::relock::Relock;
use serde::Deserialize;
use serde_json::Value;

use super::client::{Client, LinkState};
use super::{Devices, host_ids, instance_or_fault, order::Order};
use crate::server::{Call, Fault, Registry, Reply};

/// The order's file in userData (main's `prefsFile("sidebar-device-order")`).
pub(super) const ORDER_FILE: &str = "sidebar-device-order.json";
const ROWS_KEY: &str = "rows";
/// Pref (main's `prefs.json`): an older release's folds, whose `deviceOrder` is imported once.
const LEGACY_KEY: &str = "sidebarFolds";
/// A link's method and event (`DEVICE_ORDER_EXCHANGE`, `DEVICE_ORDER_CHANGED`, app-protocol.ts).
const EXCHANGE: &str = "sidebar.deviceOrder.exchange";
const CHANGED: &str = "sidebar.deviceOrder.changed";

#[derive(Clone, Copy)]
enum Edit {
    Set,
    Merge,
    Migrate,
}

/// The order this computer's identity `device_id` starts from: the rows stored, and an older release's ranks to
/// import when the file has none.
pub(super) fn stored(
    device_id: &str,
    order_file: &str,
    prefs_file: Option<&str>,
) -> Result<(Order, Option<Value>), Fault> {
    let rows = crate::hooks::pref(order_file, ROWS_KEY);
    let legacy = match (&rows, prefs_file) {
        (None, Some(prefs)) => crate::hooks::pref(prefs, LEGACY_KEY)
            .and_then(|folds| folds.get("deviceOrder").cloned())
            .filter(|ranks| ranks.as_array().is_some_and(|ranks| !ranks.is_empty())),
        _ => None,
    };
    Ok((
        Order::new(device_id, rows.as_ref().unwrap_or(&Value::Null))?,
        legacy,
    ))
}

impl Devices {
    /// An older release's ranks are imported (the file had no rows); not spread, as no other computer changed.
    pub(super) async fn import_order(&self, legacy: &Value) {
        if let Err(fault) = self.edit_order(Edit::Migrate, legacy).await {
            eprintln!(
                "momo-core: [remote] could not migrate the sidebar device order: {}",
                fault.message
            );
        }
    }

    /// Applies `edit`, stores the rows and tells the new order. True when it changed.
    async fn edit_order(&self, edit: Edit, value: &Value) -> Result<bool, Fault> {
        let _writer = self.order_write.lock().await;
        let mut next = self.order.relock().clone();
        let changed = match edit {
            Edit::Merge => next.merge(value),
            Edit::Set => next.set(value, &host_ids(&self.hosts.relock().list()))?,
            Edit::Migrate => next.migrate(value, &host_ids(&self.hosts.relock().list())),
        };
        if !changed {
            return Ok(false);
        }
        crate::hooks::set_pref(&self.order_file, ROWS_KEY, next.wire())?;
        *self.order.relock() = next;
        self.tell();
        Ok(true)
    }

    /// `remote:set-device-section-order`: the window's order, stored and spread.
    pub async fn set_section_order(&self, order: &Value) -> Result<(), Fault> {
        if self.edit_order(Edit::Set, order).await? {
            self.spread_order(None);
        }
        Ok(())
    }

    /// Device `from`'s rows over the host's exchange, merged and spread to the others. The rows held after.
    async fn merge_order(&self, from: &str, rows: &Value) -> Result<Value, Fault> {
        if self.edit_order(Edit::Merge, rows).await? {
            self.spread_order(Some(from));
        }
        Ok(self.order.relock().wire())
    }

    /// Every device connected here and every online host but `except` learns that the order changed.
    fn spread_order(&self, except: Option<&str>) {
        self.announce(|device| Some(device) != except, CHANGED, Value::Null);
        let hosts: Vec<String> = self
            .inner()
            .clients
            .iter()
            .filter(|(host, client)| {
                Some(host.as_str()) != except && client.state() == LinkState::Online
            })
            .map(|(host, _)| host.clone())
            .collect();
        for host in hosts {
            tokio::spawn(self.this().exchange_order(host));
        }
    }

    /// The host's link holds `client` and is up.
    fn holds(&self, host: &str, client: &Arc<Client>) -> bool {
        client.state() == LinkState::Online
            && self
                .inner()
                .clients
                .get(host)
                .is_some_and(|held| Arc::ptr_eq(held, client))
    }

    /// Exchanges ranks with host `host` and merges its answer; a change is spread to the others.
    fn exchange_order(self: Arc<Self>, host: String) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            let Some(client) = self.inner().clients.get(&host).cloned() else {
                return;
            };
            if client.state() != LinkState::Online {
                return;
            }
            let rows = self.order.relock().wire();
            // An older host does not exchange ranks; a dropped link exchanges on reconnect.
            let Ok(answer) = client.request(EXCHANGE, rows, None).await else {
                return;
            };
            if !self.holds(&host, &client) {
                return;
            }
            match self.edit_order(Edit::Merge, &answer).await {
                Ok(true) => self.spread_order(Some(&host)),
                Ok(false) => {}
                Err(fault) => eprintln!(
                    "momo-core: [remote] could not apply the sidebar device order: {}",
                    fault.message
                ),
            }
        })
    }
}

#[derive(Deserialize)]
struct SetParams {
    devices: u64,
    #[serde(default)]
    arg: Value,
}

#[derive(Deserialize)]
struct MergeParams {
    devices: u64,
    from: String,
    #[serde(default)]
    rows: Value,
}

#[derive(Deserialize)]
struct ExchangeParams {
    devices: u64,
    host: String,
}

pub fn register(registry: &mut Registry) {
    registry.add("remote.devices.setOrder", |call: Call| {
        Box::pin(async move {
            let params: SetParams = call.params()?;
            let devices = instance_or_fault(params.devices)?;
            devices.set_section_order(&params.arg).await?;
            Reply::json(&Value::Null)
        })
    });
    registry.add("remote.devices.mergeOrder", |call: Call| {
        Box::pin(async move {
            let params: MergeParams = call.params()?;
            let devices = instance_or_fault(params.devices)?;
            Reply::json(&devices.merge_order(&params.from, &params.rows).await?)
        })
    });
    registry.add("remote.devices.exchangeOrder", |call: Call| {
        Box::pin(async move {
            let params: ExchangeParams = call.params()?;
            let devices = instance_or_fault(params.devices)?;
            devices.exchange_order(params.host).await;
            Reply::json(&Value::Null)
        })
    });
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const ME: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaa";

    #[test]
    fn an_older_releases_ranks_are_imported_only_when_the_file_has_no_rows() {
        let prefs = "/section-order-test/prefs.json";
        crate::hooks::prefs::set(prefs, LEGACY_KEY, json!({"deviceOrder": ["local"]}));

        let (order, legacy) = stored(ME, "/section-order-test/empty.json", Some(prefs)).unwrap();
        assert_eq!(order.wire(), json!([]));
        assert_eq!(legacy, Some(json!(["local"])));

        let malformed = "/section-order-test/malformed.json";
        crate::hooks::prefs::set(malformed, ROWS_KEY, json!("invalid"));
        let (order, legacy) = stored(ME, malformed, Some(prefs)).unwrap();
        assert_eq!(order.wire(), json!([]));
        assert_eq!(legacy, None);

        let mut held = Order::new(ME, &Value::Null).unwrap();
        held.migrate(&json!(["local"]), &[]);
        let rows = "/section-order-test/rows.json";
        crate::hooks::prefs::set(rows, ROWS_KEY, held.wire());
        let (order, legacy) = stored(ME, rows, Some(prefs)).unwrap();
        assert_eq!(order.wire(), held.wire());
        assert_eq!(legacy, None);

        // Without main's prefs there is nothing to import; an empty legacy list imports nothing either.
        assert_eq!(
            stored(ME, "/section-order-test/none.json", None).unwrap().1,
            None
        );
        let empty = "/section-order-test/empty-prefs.json";
        crate::hooks::prefs::set(empty, LEGACY_KEY, json!({"deviceOrder": []}));
        assert_eq!(
            stored(ME, "/section-order-test/none.json", Some(empty))
                .unwrap()
                .1,
            None
        );
    }
}
