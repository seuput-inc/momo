//! Node's `net.resolveHost` (the OS resolver, on a worker, under the partition's network policy) and the partitions'
//! cookie and policy hooks (`session`). Node's `net.fetch`/`net.request` and the native HTTP transport behind them
//! (CFNetwork, WinHTTP) are gone: nothing in main called them (H final's twenty-second unit).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;
use shell_core::netmap;

use crate::node_host::{self, Call};

pub mod session;

pub fn dispatch(call: Call) -> Option<Call> {
    match call.method.as_str() {
        "net.resolveHost" => resolve(call),
        _ => return Some(call),
    }
    None
}

fn resolve(call: Call) {
    let Some(name) = call.str("host").filter(|name| !name.trim().is_empty()) else {
        return call.err("invalid", "net.resolveHost needs a host");
    };
    if let Err(error) = netmap::cache_usage(call.params.get("cacheUsage").and_then(Value::as_str)) {
        return call.err("invalid", error);
    }
    let partition = call.str("partition").unwrap_or_default();
    match session::policy(&partition) {
        Err(error) => return call.err("failed", error),
        Ok(policy) if policy.deny_network => {
            return call.err("denied", "network requests are disabled for this partition");
        }
        Ok(_) => {}
    }
    // All modes use the OS resolver; no separate Chromium/DoH cache exists in this shell.
    let call_id = call.id();
    let slot = Arc::new(Mutex::new(Some(call)));
    let cancelled = slot.clone();
    node_host::on_cancel(call_id, move || {
        if let Some(call) = cancelled.lock().unwrap().take() {
            call.err("cancelled", netmap::error_text(-3));
        }
    });
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    if let Err(error) = std::thread::Builder::new()
        .name("net-dns".into())
        .spawn(move || {
            let _ = send.send(netmap::resolve_system(&name));
        })
    {
        node_host::forget_cancel(call_id);
        if let Some(call) = slot.lock().unwrap().take() {
            call.err("failed", error.to_string());
        }
        return;
    }
    let waiting = slot.clone();
    if let Err(error) = std::thread::Builder::new()
        .name("net-dns-deadline".into())
        .spawn(move || {
            let result = receive
                .recv_timeout(Duration::from_secs(15))
                .unwrap_or(Err(-105));
            node_host::forget_cancel(call_id);
            let call = waiting.lock().unwrap().take();
            if let Some(call) = call {
                match result {
                    Ok(addresses) => call.ok(netmap::endpoints_json(&addresses)),
                    Err(code) => call.err("failed", netmap::error_text(code)),
                }
            }
        })
    {
        node_host::forget_cancel(call_id);
        if let Some(call) = slot.lock().unwrap().take() {
            call.err("failed", error.to_string());
        }
    }
}
