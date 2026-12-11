//! The bytes a paired device keeps and carries for its hosts (native-rust ledger R8; was the I/O of
//! `src/main/remote/{transcript-cache,image-blob-cache,sign-in-relay,preview-relay-tunnels}.ts` and
//! `src/main/preview/relay-socket.ts`): the device's copies
//! of its hosts' subagent journals and tail pages (`transcripts`), the pictures of those transcripts by content
//! address (`blobs`), the stand-in on this computer's loopback for a host's browser sign-in (`signin`), the
//! socket to a tab's browser relay that a Preview page here or on a paired device drives (`relay`), and both ends of the byte
//! tunnel to a host tab's dev server (`ports`), and the bytes of a managed worker's result artifact read on its
//! execution host and staged, hash-checked, on the item owner's computer (`artifact`).
//!
//! A device's tab in the core (`remote::devices::tabs`, R-D) reads through the caches and runs the sign-in stand-in
//! itself, asking its host over the link it holds.
//!
//! Methods: `remotebytes.signInReplay`, `remotebytes.signInCancel`, `remotebytes.relayOpen`,
//! `remotebytes.tunnelOpen`, `remotebytes.tunnelSend`, `remotebytes.tunnelForget`, `remotebytes.portListen`,
//! `remotebytes.portDial`. Pushes: `remotebytes.relaySend`, `remotebytes.relayClose`, `remotebytes.tunnelRemember`,
//! `remotebytes.tunnelClose`, `remotebytes.tunnelDispose`, `remotebytes.portUnlisten`, `remotebytes.portSend`,
//! `remotebytes.portClose`. Events: `remotebytes.relay`, `remotebytes.tunnelDropped`, `remotebytes.port`.

pub mod artifact;
pub mod blobs;
mod folder;
mod ports;
mod relay;
pub use relay::send_frame as send_relay_frame;
pub mod signin;
pub mod transcripts;

use crate::server::{Fault, Registry};

/// A device link ended: the browser relay tunnels it carried close (`relay::link_ended`).
pub fn link_ended(link: u64) {
    relay::link_ended(link);
}

pub fn register(registry: &mut Registry) {
    registry.add("remotebytes.signInReplay", |call| {
        Box::pin(signin::replay(call))
    });
    registry.add("remotebytes.signInCancel", |call| {
        Box::pin(signin::cancel(call))
    });
    relay::register(registry);
    registry.add("remotebytes.portListen", |call| {
        Box::pin(ports::listen(call))
    });
    registry.add("remotebytes.portDial", |call| Box::pin(ports::dial(call)));
    registry.add_push("remotebytes.portUnlisten", ports::unlisten);
    registry.add_push("remotebytes.portSend", ports::send);
    registry.add_push("remotebytes.portClose", ports::close);
}

/// A blocking part of a request (the caches' file work) on tokio's blocking threads.
pub async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Fault> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(Fault::internal)
}

/// How JavaScript reads a JSON value's type, on its raw text (serde keeps no `undefined`, so a key present with
/// `null` stays present, as `JSON.parse` keeps it).
pub mod js {
    use serde_json::value::RawValue;

    pub fn is_number(raw: &RawValue) -> bool {
        number(raw).is_some()
    }

    pub fn number(raw: &RawValue) -> Option<f64> {
        let text = raw.get();
        if text.starts_with('-') || text.starts_with(|c: char| c.is_ascii_digit()) {
            text.parse().ok()
        } else {
            None
        }
    }

    pub fn is_string(raw: &RawValue) -> bool {
        raw.get().starts_with('"')
    }

    pub fn is_array(raw: &RawValue) -> bool {
        raw.get().starts_with('[')
    }

    /// `typeof value === "object" && value !== null`: an object or an array.
    pub fn is_object(raw: &RawValue) -> bool {
        raw.get().starts_with('{') || is_array(raw)
    }

    /// The elements of an array's raw text, without the brackets (empty for `[]`).
    pub fn elements(raw: &RawValue) -> &str {
        let text = raw.get();
        text[1..text.len() - 1].trim()
    }
}

#[cfg(test)]
mod tests;
