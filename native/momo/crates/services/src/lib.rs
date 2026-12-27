//! `momo-services`: subsystems of the core process (`momo-core`) that stand on the lower layers alone, split out so
//! that no one `rustc` holds the whole core: ai-memory and memory care (`aimemory`, `care`, `upkeep`, `memsync`), the
//! stock helper (`stock`), SSH, VMs and the supervisor (`ssh`, `vms`, `supervise`), the Terminal panel's terminals (`terminal`), the browsers (`browsers`,
//! `browsing`), live logs (`logs`), transcription and archives. `momo-core` re-exports every module here under the
//! same name (`crate::aimemory::…` reads the same in both crates), registers their methods and closes them when a
//! connection ends (`server::registry`).

pub mod aimemory;
pub mod archive;
pub mod browsers;
pub mod browsing;
pub mod care;
pub mod home_repo;
pub mod logs;
pub mod memsync;
pub mod ssh;
pub mod stock;
pub mod supervise;
pub mod terminal;
pub mod transcription;
pub mod upkeep;
pub mod vms;

// The lower layers (`crates/base`, `crates/remote`), under the names these modules used when they were part of
// `momo-core`.
#[cfg(windows)]
use momo_base::user_app;
#[cfg(test)]
use momo_base::wire;
use momo_base::{disk, fs, git, hex, http, ipc, json, run, server, sys, termhistory, trackers, vt};
use momo_remote::remote;

/// JavaScript's Unicode `\p{L}`, used by the model research language field.
/// `char::is_alphabetic` also accepts letter numbers and some combining marks.
pub fn is_letter(c: char) -> bool {
    use icu_properties::CodePointMapData;
    use icu_properties::props::{GeneralCategory, GeneralCategoryGroup};
    GeneralCategoryGroup::Letter.contains(CodePointMapData::<GeneralCategory>::new().get(c))
}
