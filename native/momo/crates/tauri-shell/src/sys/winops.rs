//! Per-window Win32 operations Tauri does not offer: taskbar and focus flags, showing without activation, the
//! topmost placement and rounded corners of the notification popup.

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GetWindowLongPtrW, HWND_TOPMOST, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE,
    SWP_SHOWWINDOW, SetWindowLongPtrW, SetWindowPos, ShowWindow, WS_EX_APPWINDOW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};

fn ex_style(hwnd: isize) -> isize {
    // SAFETY: reads a window's extended style.
    unsafe { GetWindowLongPtrW(hwnd as HWND, GWL_EXSTYLE) }
}

fn set_ex_style(hwnd: isize, style: isize) {
    // SAFETY: writes a window's extended style; the window is ours.
    unsafe { SetWindowLongPtrW(hwnd as HWND, GWL_EXSTYLE, style) };
}

fn modify_ex(hwnd: isize, add: u32, remove: u32) {
    set_ex_style(hwnd, (ex_style(hwnd) | add as isize) & !(remove as isize));
}

pub fn set_skip_taskbar(hwnd: isize, skip: bool) {
    if skip {
        modify_ex(hwnd, WS_EX_TOOLWINDOW, WS_EX_APPWINDOW);
    } else {
        modify_ex(hwnd, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW);
    }
}

pub fn set_focusable(hwnd: isize, focusable: bool) {
    if focusable {
        modify_ex(hwnd, 0, WS_EX_NOACTIVATE);
    } else {
        modify_ex(hwnd, WS_EX_NOACTIVATE, 0);
    }
}

/// Shows the window without activating it or taking the foreground (`showInactive`, and any window that cannot be focused).
pub fn show_no_activate(hwnd: isize) {
    // SAFETY: shows a window of ours; the return value is the previous visibility, not an error.
    unsafe { ShowWindow(hwnd as HWND, SW_SHOWNOACTIVATE) };
}

pub fn is_focusable(hwnd: isize) -> bool {
    ex_style(hwnd) & WS_EX_NOACTIVATE as isize == 0
}

/// Places, sizes and shows the window above every non-topmost window, in physical pixels, without activating it
/// (the notification popup: it must never take focus from what the person is typing).
pub fn show_topmost_at(hwnd: isize, x: i32, y: i32, width: i32, height: i32) {
    // SAFETY: SetWindowPos on a window of ours; failure leaves it where it was.
    unsafe {
        SetWindowPos(
            hwnd as HWND,
            HWND_TOPMOST,
            x,
            y,
            width,
            height,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        )
    };
}

pub fn hide(hwnd: isize) {
    // SAFETY: hides a window of ours; the return value is the previous visibility, not an error.
    unsafe { ShowWindow(hwnd as HWND, SW_HIDE) };
}

/// The extended styles that keep a window out of the way: (no-activate, tool window, topmost).
pub fn unobtrusive_flags(hwnd: isize) -> (bool, bool, bool) {
    let style = ex_style(hwnd);
    let has = |flag: u32| style & flag as isize != 0;
    (
        has(WS_EX_NOACTIVATE),
        has(WS_EX_TOOLWINDOW),
        has(WS_EX_TOPMOST),
    )
}

/// `DWMWA_WINDOW_CORNER_PREFERENCE` = `DWMWCP_ROUND`: Windows 11's rounded corners for a window without a caption
/// (earlier builds ignore it).
pub fn set_round_corners(hwnd: isize) {
    let round: i32 = 2;
    // SAFETY: DwmSetWindowAttribute with a 4-byte value for a window of ours; failure leaves square corners.
    unsafe { DwmSetWindowAttribute(hwnd as HWND, 33, (&round as *const i32).cast(), 4) };
}
