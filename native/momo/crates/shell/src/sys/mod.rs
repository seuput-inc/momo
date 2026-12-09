//! Every raw Windows call of the library, in one place (the calls only `tauri-shell` makes live in
//! its own `sys`). `unsafe_code` is denied crate-wide and allowed here; each block carries its `// SAFETY:` line.
#![allow(unsafe_code)]

pub mod comthread;
mod crypt;
pub mod desk;
pub mod dialogs;
pub mod system;

pub use crypt::{dpapi_protect, dpapi_unprotect, known_folder};
