//! The web edge (unit 8a): the HTTP server of the phone page, built here and not yet serving.

pub mod archive;
pub mod assets;
pub mod auth;
pub mod batch;
pub mod blobs;
pub mod body;
pub mod bytes;
pub mod deps;
pub mod devices;
pub mod file_edits;
pub mod host;
pub mod ipc;
pub mod layouts;
pub mod limits;
mod notifier;
pub(crate) mod pairing;
mod presence;
pub mod push;
pub mod refusal;
pub mod relay;
pub mod router;
mod save;
pub mod server;
mod settings;
pub(crate) use settings::owner_host;
pub mod store;
pub mod uploads;
pub mod ws;

/// The wall clock in milliseconds, as `Date.now()` reads it.
fn now_ms() -> i64 {
    momo_base::clock::wall_ms() as i64
}

/// A fresh connection or approval id (`randomUUID()`).
fn uuid() -> Option<String> {
    let mut bytes = [0u8; 16];
    crate::sys::random(&mut bytes).ok()?;
    Some(crate::uuid_v4(bytes))
}

#[cfg(test)]
mod ws_wire;

#[cfg(test)]
mod matrix_replay;

#[cfg(test)]
mod edge_ws;

#[cfg(test)]
mod proof_browsers;
