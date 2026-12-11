//! `momo-remote`: the core's (`momo-core`) remote devices and web edge, split out so that no one `rustc` holds the
//! whole core: the link to paired computers and what it carries (`remote`), the bytes a device keeps and carries for
//! its hosts (`remotebytes`), the phone page's server (`web`) and the one sender of pushes to pages (`pages`).
//! `momo-core` re-exports every module here under the same name (`crate::remote::…` reads the same in both crates),
//! registers their methods and installs what they ask of the layer above (`hooks`).

pub mod hooks;
pub mod pages;
pub mod remote;
pub mod remotebytes;
pub mod web;

// The lower layer (`crates/base`), under the names these modules used when they were part of `momo-core`.
use momo_base::{
    clock, control, disk, fs, git, hex, http, hub, ipc, keepawake, run, server, sha256_hex, sys,
    tailscale,
};
#[cfg(test)]
use momo_base::{ports, wire};

/// A string's `length` in JavaScript: its UTF-16 units.
fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `randomUUID()`'s text of 16 bytes: the version (4) and variant bits set, lowercase hex in 8-4-4-4-12 groups.
fn uuid_v4(mut bytes: [u8; 16]) -> String {
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex = hex(&bytes);
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

/// The first `max` UTF-16 units of `text`, never splitting a character.
fn take_units(text: &str, max: usize) -> String {
    let mut units = 0;
    text.chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= max
        })
        .collect()
}
