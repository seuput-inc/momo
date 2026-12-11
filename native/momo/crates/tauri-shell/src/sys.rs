//! The Windows calls only this shell makes (toasts, menus, the taskbar, window styles, the shell's verbs, the
//! clipboard, child processes, durable file replace, the named pipes). What `shell_core`'s own modules need stays in `shell_core::sys`.
//! `unsafe_code` is denied crate-wide and allowed here; each block carries its `// SAFETY:` line.
#![allow(unsafe_code)]

#[path = "sys/childproc.rs"]
pub mod childproc;
#[path = "sys/clipboard.rs"]
pub mod clipboard;
#[path = "sys/file.rs"]
pub mod file;
#[path = "sys/menu.rs"]
pub mod menu;
#[path = "sys/pipe.rs"]
pub mod pipe;
#[path = "sys/shellops.rs"]
pub mod shellops;
#[path = "sys/taskbar.rs"]
pub mod taskbar;
#[path = "sys/toast.rs"]
pub mod toast;
#[path = "sys/winops.rs"]
pub mod winops;

/// `s` as a NUL-terminated UTF-16 string for the `W` calls.
pub(crate) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}
