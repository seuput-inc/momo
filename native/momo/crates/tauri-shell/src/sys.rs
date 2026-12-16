//! The Windows calls only this shell makes (menus, the taskbar, window styles, the shell's verbs, the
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
#[path = "sys/thumbnail.rs"]
pub mod thumbnail;
#[path = "sys/winops.rs"]
pub mod winops;

/// `s` as a NUL-terminated UTF-16 string for the `W` calls.
pub(crate) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Called once from Tauri setup on the thread that pumps the WebView2 windows.
pub(crate) fn prioritize_ui_thread() -> std::io::Result<()> {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
    };
    // SAFETY: the pseudo-handle belongs to the calling thread and requires no CloseHandle.
    if unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod priority_tests {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, GetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
    };

    #[test]
    fn ui_priority_is_above_normal_on_the_calling_thread() {
        std::thread::spawn(|| {
            super::prioritize_ui_thread().unwrap();
            // SAFETY: GetCurrentThread returns a pseudo-handle valid on this thread.
            assert_eq!(
                unsafe { GetThreadPriority(GetCurrentThread()) },
                THREAD_PRIORITY_ABOVE_NORMAL
            );
        })
        .join()
        .unwrap();
    }
}
