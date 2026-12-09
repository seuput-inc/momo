//! The macOS counterparts of `sys`: AppKit and process calls only this shell makes. What `shell_core`'s own modules
//! and its tests need stays in `shell_core::sys_mac`. `unsafe_code` is allowed here; each block carries its
//! `// SAFETY:` line.
#![allow(unsafe_code)]

#[path = "sys_mac/app.rs"]
pub mod app;
#[path = "sys_mac/childproc.rs"]
pub mod childproc;
#[path = "sys_mac/clipboard.rs"]
pub mod clipboard;
#[path = "sys_mac/menu.rs"]
pub mod menu;
#[path = "sys_mac/popup_panel.rs"]
pub mod popup_panel;
#[path = "sys_mac/shellops.rs"]
pub mod shellops;
#[path = "sys_mac/toast.rs"]
pub mod toast;
#[path = "sys_mac/window.rs"]
pub mod window;
