//! Shared shell library (`shell_core`) used by `tauri-shell` and `momo-launcher`.

pub mod accelerator;
pub mod childproc;
pub mod clipboard_password;
pub mod conn;
pub mod desk_state;
pub mod dialog_spec;
pub mod facts;
pub mod frame;
pub mod hotkey;
pub mod launcher;
pub mod menu_model;
pub mod migrate;
pub mod native_ui;
pub mod netmap;
pub mod netproxy;
pub mod notify_spec;
pub mod range;
pub mod shell_args;
pub mod shell_env;
pub mod spell;
pub mod startup;
pub mod tray_image;
pub mod wire;

#[cfg(windows)]
pub mod sys;

#[cfg(target_os = "macos")]
pub mod sys_mac;
