//! Shared shell library (`shell_core`) used by `tauri-shell` and `momo-launcher`.

pub mod conn;
pub mod desk_state;
pub mod dialog_spec;
pub mod facts;
pub mod frame;
pub mod hotkey;
pub mod launcher;
pub mod migrate;
pub mod netmap;
pub mod range;
pub mod shell_args;
pub mod spell;
pub mod startup;
pub mod tray_image;
pub mod wire;

#[cfg(windows)]
pub mod sys;

#[cfg(target_os = "macos")]
pub mod sys_mac;
