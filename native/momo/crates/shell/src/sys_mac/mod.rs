//! macOS counterparts of `sys` (UNVERIFIED on macOS).
#![allow(unsafe_code)]

pub mod desk;
pub mod dialogs;
pub mod keychain;
pub mod system;

// AppKit's classes (NSAlert, NSOpenPanel, NSApplication, …) are reached by name at run time (`class!`), which finds
// them only when the framework is loaded: link it for every binary that uses this module, `tests/mac_alert.rs` too.
#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {}

pub use system::{displays, on_battery, preferred_languages, reduced_motion, system_locale, theme};
