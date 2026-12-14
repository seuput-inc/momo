//! Per-window Win32 operations for showing and focusing windows.

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GetWindowLongPtrW, SW_SHOWNOACTIVATE, ShowWindow, WS_EX_NOACTIVATE,
};

fn ex_style(hwnd: isize) -> isize {
    // SAFETY: reads a window's extended style.
    unsafe { GetWindowLongPtrW(hwnd as HWND, GWL_EXSTYLE) }
}

/// Shows the window without activating it or taking the foreground (`showInactive`, and any window that cannot be focused).
pub fn show_no_activate(hwnd: isize) {
    // SAFETY: shows a window of ours; the return value is the previous visibility, not an error.
    unsafe { ShowWindow(hwnd as HWND, SW_SHOWNOACTIVATE) };
}

pub fn is_focusable(hwnd: isize) -> bool {
    ex_style(hwnd) & WS_EX_NOACTIVATE as isize == 0
}
