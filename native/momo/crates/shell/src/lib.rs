//! Shared shell library (`shell_core`) used by `tauri-shell` and `momo-launcher`.

pub mod desk_state;
pub mod dialog_spec;
pub mod facts;
pub mod hotkey;
pub mod launcher;
pub mod migrate;
pub mod preview_vault;
pub mod startup;

#[cfg(windows)]
pub mod sys;

#[cfg(target_os = "macos")]
pub mod sys_mac;
