//! `momo-autopilot`: the core's (`momo-core`) Autopilot runs (`autopilot`), split out so that no one `rustc` holds the
//! whole core. It stands on the lower layer alone (`momo-base`); `momo-core` re-exports it under the same name
//! (`crate::autopilot::…` reads the same in both crates) and registers its methods.

pub mod autopilot;

// The lower layer (`crates/base`), under the names these modules used when they were part of `momo-core`.
#[cfg(any(test, feature = "test-support"))]
use momo_base::wire;
use momo_base::{disk, fs, git, hex, json, ports, run, server, sys};
