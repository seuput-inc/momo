//! What `momo-core`'s `procs` shares with this crate (`momo-core` re-exports it there).

use serde::Serialize;

/// What is known of the other end of a closed output path, from least to most certain that the reader is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
// Only macOS tells `Open` and `Unknown` (a socket); a Windows pipe that reads closing is always `Closed`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[serde(rename_all = "lowercase")]
pub enum Peer {
    /// The other end is still there (macOS: a Unix socket this end shut down for writing, still connected).
    Open,
    /// Nothing tells (macOS: a socket of another family).
    Unknown,
    /// The other end was closed (a pipe at end of file, a disconnected Unix socket, a Windows pipe closing).
    Closed,
}
