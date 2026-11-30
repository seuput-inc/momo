//! WebView2 is a child HWND. A hit test on the app HWND alone never sees a real pointer over its
//! page. Put a shaped, non-activating input window over just the non-client pixels of the row.
#![allow(unsafe_code)]

use crate::chrome_hit::{self, Cell, Hit};
use crate::registry::Identity;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BLACK_BRUSH, ClientToScreen, CombineRgn, CreateRectRgn, DeleteObject, GetStockObject, RGN_DIFF,
    RGN_OR, ScreenToClient, SetRectRgn, SetWindowRgn,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, ReleaseCapture, SetCapture, TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT,
    TrackMouseEvent,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CaptionButton {
    Minimize,
    Maximize,
    Close,
}

impl CaptionButton {
    fn from_hit(hit: WPARAM) -> Option<Self> {
        match hit as u32 {
            HTMINBUTTON => Some(Self::Minimize),
            HTMAXBUTTON => Some(Self::Maximize),
            HTCLOSE => Some(Self::Close),
            _ => None,
        }
    }

    fn hit_code(self) -> u32 {
        match self {
            Self::Minimize => HTMINBUTTON,
            Self::Maximize => HTMAXBUTTON,
            Self::Close => HTCLOSE,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Minimize => "minimize",
            Self::Maximize => "maximize",
            Self::Close => "close",
        }
    }

    fn sys_command(self, maximized: bool) -> u32 {
        match self {
            Self::Minimize => SC_MINIMIZE,
            Self::Maximize if maximized => SC_RESTORE,
            Self::Maximize => SC_MAXIMIZE,
            Self::Close => SC_CLOSE,
        }
    }
}

struct Row {
    identity: Identity,
    child: HWND,
    cells: Vec<Cell>,
    width: i32,
    height: i32,
    edge: i32,
    visible: bool,
    in_size_move: bool,
    hover: Option<&'static str>,
    pressed: Option<(CaptionButton, HWND)>,
}

thread_local! {
    // The HWND procedures and layout changes all run on this window's UI thread.
    static ROWS: RefCell<HashMap<HWND, Row>> = RefCell::default();
}

fn error() -> String {
    std::io::Error::last_os_error().to_string()
}

pub(super) fn page_zoom(view: &tauri::webview::PlatformWebview) -> Result<f64, String> {
    let mut zoom = 0.0;
    // SAFETY: with_webview supplies the live controller on its owning thread. Read its current
    // factor, including keyboard zoom, not the last factor Node requested.
    unsafe { view.controller().ZoomFactor(&mut zoom) }.map_err(|e| e.to_string())?;
    (zoom.is_finite() && zoom > 0.0)
        .then_some(zoom)
        .ok_or_else(|| "invalid WebView2 zoom".into())
}

fn parse(value: &Value, row: &chrome_hit::RowBounds) -> Result<(i32, i32, Vec<Cell>), String> {
    let coord = |n: &Value| n.as_u64().filter(|n| *n <= 65535).map(|n| n as i32);
    let width = coord(&value["width"]).ok_or("invalid title bar width")?;
    let height = coord(&value["height"]).ok_or("invalid title bar height")?;
    let raw = value["cells"]
        .as_array()
        .ok_or("invalid title bar regions")?;
    if !row.accepts(width, height, raw.len()) {
        return Err("regions exceed the native title bar".into());
    }
    let mut cells = Vec::with_capacity(raw.len());
    for item in raw {
        let hit = match item[0].as_str() {
            Some("client") => Hit::Client,
            Some("drag") => Hit::Caption,
            Some("minimize") => Hit::Minimize,
            Some("maximize") => Hit::Maximize,
            Some("close") => Hit::Close,
            _ => return Err("unknown title bar region".into()),
        };
        let [Some(l), Some(t), Some(r), Some(b)] = [1, 2, 3, 4].map(|i| coord(&item[i])) else {
            return Err("invalid title bar bounds".into());
        };
        if r > width {
            return Err("title bar region outside its cell".into());
        }
        if l >= row.width && l < r && matches!(hit, Hit::Client | Hit::Caption) {
            continue;
        }
        let cell = Cell {
            hit,
            bounds: [l, t, r.min(row.width), b],
        };
        if !row.contains(&cell) {
            return Err("title bar region outside its cell".into());
        }
        cells.push(cell);
    }
    Ok((row.width, height, cells))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LayoutOutcome {
    Applied,
    Deferred,
}

fn is_in_size_move(parent: HWND) -> bool {
    ROWS.with_borrow(|rows| rows.get(&parent).is_some_and(|row| row.in_size_move))
}

pub(super) fn layout(
    parent: HWND,
    identity: Identity,
    value: &Value,
    zoom: f64,
) -> Result<LayoutOutcome, String> {
    if is_in_size_move(parent) {
        // Defer region updates while the user is actively dragging a window border;
        // `exit_size_move` triggers a settled sync once WM_EXITSIZEMOVE completes.
        return Ok(LayoutOutcome::Deferred);
    }
    let (actual, edge, fullscreen) = geometry(parent);
    // SAFETY: the calling app's actual window, on its owning UI thread.
    let scale = f64::from(unsafe { GetDpiForWindow(parent) }) / 96.0 * zoom;
    let (width, height, cells) = parse(
        value,
        &chrome_hit::RowBounds {
            width: actual,
            scale,
        },
    )?;
    let target_height = height.max(edge);
    let visible = !fullscreen && width.abs_diff(actual) <= 1;
    let existing = ROWS.with_borrow(|rows| {
        rows.get(&parent).map(|r| {
            let same_shape = r.width == width && r.edge == edge && r.cells == cells;
            let same_size = r.width == width && r.height == target_height;
            (r.child, same_shape, same_size, r.visible)
        })
    });
    if let Some((_, true, true, prev_visible)) = existing
        && prev_visible == visible
    {
        ROWS.with_borrow_mut(|rows| {
            if let Some(row) = rows.get_mut(&parent) {
                row.identity = identity;
            }
        });
        return Ok(LayoutOutcome::Applied);
    }
    // SAFETY: created on the owning thread. The parent owns the child through WM_DESTROY.
    let child = match existing {
        Some((child, _, _, _)) => child,
        None => unsafe {
            let class = windows_sys::w!("MomoTitleBarInput");
            let instance = GetModuleHandleW(null());
            // WindowFromPoint skips static text controls; the input window needs its own class.
            // Register once so later windows don't leave ERROR_CLASS_ALREADY_EXISTS in GetLastError.
            static REGISTER: std::sync::Once = std::sync::Once::new();
            REGISTER.call_once(|| {
                RegisterClassW(&WNDCLASSW {
                    style: CS_DBLCLKS,
                    lpfnWndProc: Some(input),
                    hInstance: instance,
                    hbrBackground: GetStockObject(BLACK_BRUSH),
                    lpszClassName: class,
                    ..Default::default()
                });
            });
            let child = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_NOACTIVATE,
                class,
                null(),
                WS_CHILD,
                0,
                0,
                0,
                0,
                parent,
                null_mut(),
                instance,
                null(),
            );
            if child.is_null() {
                return Err(error());
            }
            // Alpha zero makes a layered window input-transparent too; one keeps the page visible.
            if SetLayeredWindowAttributes(child, 0, 1, LWA_ALPHA) == 0 {
                let err = error();
                DestroyWindow(child);
                return Err(err);
            }
            child
        },
    };
    let needs_shape = !matches!(existing, Some((_, true, _, _)));
    if needs_shape && let Err(err) = shape(child, &cells, width, edge) {
        if existing.is_none() {
            // SAFETY: discard the new child if its input mask could not be installed.
            unsafe {
                DestroyWindow(child);
            }
        } else {
            // Invalidate the cached row so a subsequent retry cannot hit stale geometry.
            forget(parent);
        }
        return Err(err);
    }
    let same_size = matches!(existing, Some((_, _, true, _)));
    let mut flags = SWP_NOACTIVATE
        | SWP_NOOWNERZORDER
        | SWP_NOREDRAW
        | if visible {
            SWP_SHOWWINDOW
        } else {
            SWP_HIDEWINDOW
        };
    if same_size {
        flags |= SWP_NOSIZE | SWP_NOMOVE;
    }
    #[cfg(test)]
    let swp_ok = {
        tests::record_swp();
        if tests::take_fail_next_swp() {
            false
        } else {
            // SAFETY: position only the owned input child in a single call, never activate or move a different app window.
            unsafe { SetWindowPos(child, HWND_TOP, 0, 0, width, target_height, flags) != 0 }
        }
    };
    #[cfg(not(test))]
    // SAFETY: position only the owned input child in a single call, never activate or move a different app window.
    let swp_ok = unsafe { SetWindowPos(child, HWND_TOP, 0, 0, width, target_height, flags) != 0 };
    if !swp_ok {
        let err = error();
        if existing.is_none() {
            // SAFETY: discard the new child if initial positioning failed so nothing is orphaned.
            unsafe {
                DestroyWindow(child);
            }
        } else {
            // `shape()` may have already replaced the child's region; clear the cached row so a
            // retry back to the previous geometry is never skipped as a cache hit.
            forget(parent);
        }
        return Err(err);
    }
    // Commit the cached geometry only after SetWindowPos succeeds so a transient failure can be retried.
    ROWS.with_borrow_mut(|rows| {
        let (hover, pressed, in_size_move) = rows.get(&parent).map_or((None, None, false), |row| {
            (row.hover, row.pressed, row.in_size_move)
        });
        rows.insert(
            parent,
            Row {
                identity,
                child,
                cells,
                width,
                height: target_height,
                edge: if visible { edge } else { -1 },
                visible,
                in_size_move,
                hover,
                pressed,
            },
        );
    });
    if !visible {
        hover(parent, 0);
    }
    Ok(LayoutOutcome::Applied)
}

fn shape(child: HWND, cells: &[Cell], width: i32, edge: i32) -> Result<(), String> {
    #[cfg(test)]
    tests::record_shape();
    // SAFETY: temporary regions belong to this thread. SetWindowRgn takes ownership on success.
    // Pass bRedraw = 0: MomoTitleBarInput is an input-only layered child (alpha 1) with no visible content.
    unsafe {
        let mask = CreateRectRgn(0, 0, 0, 0);
        let rect = CreateRectRgn(0, 0, 0, 0);
        let mut ok = !mask.is_null() && !rect.is_null();
        for cell in cells {
            let [l, t, r, b] = cell.bounds;
            ok = ok
                && SetRectRgn(rect, l, t, r, b) != 0
                && CombineRgn(
                    mask,
                    mask,
                    rect,
                    if cell.hit == Hit::Client {
                        RGN_DIFF
                    } else {
                        RGN_OR
                    },
                ) != 0;
        }
        if edge > 0 {
            ok = ok
                && SetRectRgn(rect, 0, 0, width, edge) != 0
                && CombineRgn(mask, mask, rect, RGN_OR) != 0;
        }
        ok = ok && SetWindowRgn(child, mask, 0) != 0;
        DeleteObject(rect);
        if !ok {
            DeleteObject(mask);
            return Err("could not shape the title bar input region".into());
        }
    }
    Ok(())
}

fn geometry(parent: HWND) -> (i32, i32, bool) {
    // SAFETY: tao 0.37.2 WindowFlags::to_window_styles keeps WS_SYSMENU on a frameless app HWND
    // and removes WS_OVERLAPPEDWINDOW (including WS_SYSMENU) for native full screen.
    unsafe {
        let mut bounds = RECT::default();
        GetClientRect(parent, &mut bounds);
        let style = GetWindowLongPtrW(parent, GWL_STYLE) as u32;
        let resize = if style & WS_THICKFRAME != 0 && IsZoomed(parent) == 0 {
            GetSystemMetricsForDpi(SM_CYFRAME, GetDpiForWindow(parent))
        } else {
            0
        };
        (bounds.right, resize, style & WS_SYSMENU == 0)
    }
}

pub(super) fn resized(parent: HWND) {
    let (actual, edge, fullscreen) = geometry(parent);
    let update = ROWS.with_borrow(|rows| {
        let row = rows.get(&parent)?;
        let visible = !fullscreen && !row.in_size_move && row.width.abs_diff(actual) <= 1;
        if !visible && !row.visible {
            // Already hidden (e.g. repeated WM_SIZE frames during a drag resize): skip redundant SetWindowPos.
            return None;
        }
        let new_mask = if visible && edge != row.edge {
            // Build outside the RefCell borrow: SetWindowRgn can dispatch window messages.
            Some(row.cells.clone())
        } else {
            None
        };
        Some((row.child, visible, new_mask))
    });
    if let Some((child, visible, new_mask)) = update {
        let ready = new_mask.is_none_or(|cells| shape(child, &cells, actual, edge).is_ok());
        let next_visible = visible && ready;
        let show = if next_visible {
            SWP_SHOWWINDOW
        } else {
            hover(parent, 0);
            SWP_HIDEWINDOW
        };
        #[cfg(test)]
        tests::record_swp();
        // SAFETY: Tauri reorders its own resize child in WM_SIZE. Put our shaped row above it.
        let ok = unsafe {
            SetWindowPos(
                child,
                HWND_TOP,
                0,
                0,
                0,
                0,
                show | SWP_NOACTIVATE | SWP_NOSIZE | SWP_NOMOVE | SWP_NOOWNERZORDER | SWP_NOREDRAW,
            ) != 0
        };
        if ok {
            ROWS.with_borrow_mut(|rows| {
                if let Some(row) = rows.get_mut(&parent) {
                    row.visible = next_visible;
                    row.edge = if next_visible { edge } else { -1 };
                }
            });
        }
    }
}

/// Called on `WM_ENTERSIZEMOVE`: hides the shaped title-bar input child once for the duration
/// of the modal drag so intermediate `WM_SIZE` frames do zero child-HWND work.
pub(super) fn enter_size_move(parent: HWND) {
    cancel_press(parent);
    let hide = ROWS.with_borrow_mut(|rows| {
        let row = rows.get_mut(&parent)?;
        row.in_size_move = true;
        if !row.visible {
            return None;
        }
        Some(row.child)
    });
    if let Some(child) = hide {
        hover(parent, 0);
        #[cfg(test)]
        tests::record_swp();
        // SAFETY: hide the owned input child once while dragging; never activate or steal focus.
        let ok = unsafe {
            SetWindowPos(
                child,
                HWND_TOP,
                0,
                0,
                0,
                0,
                SWP_HIDEWINDOW
                    | SWP_NOACTIVATE
                    | SWP_NOSIZE
                    | SWP_NOMOVE
                    | SWP_NOOWNERZORDER
                    | SWP_NOREDRAW,
            ) != 0
        };
        if ok {
            ROWS.with_borrow_mut(|rows| {
                if let Some(row) = rows.get_mut(&parent) {
                    row.visible = false;
                    row.edge = -1;
                }
            });
        }
    }
}

/// Called on `WM_EXITSIZEMOVE`: resumes normal title-bar hit regions and prompts the page
/// to publish final regions for the settled window size.
pub(super) fn exit_size_move(parent: HWND) {
    let id = ROWS.with_borrow_mut(|rows| {
        let row = rows.get_mut(&parent)?;
        row.in_size_move = false;
        Some(row.identity)
    });
    resized(parent);
    if let Some(id) = id {
        #[cfg(not(test))]
        crate::page_push::detached(id, "window-chrome:resize-settled", &[]);
        #[cfg(test)]
        let _ = id;
    }
}

pub(super) fn forget(parent: HWND) {
    let old = ROWS.with_borrow_mut(|rows| rows.remove(&parent));
    if let Some(row) = old {
        // SAFETY: rows are forgotten on navigation and at WM_DESTROY on their owner's thread.
        // Only release capture if the destroyed chrome child or an active caption press owns it,
        // never an unrelated capture held by the parent window.
        unsafe {
            let captured = GetCapture();
            if !captured.is_null()
                && (captured == row.child
                    || row.pressed.is_some_and(|(_, owner)| owner == captured))
            {
                ReleaseCapture();
            }
            DestroyWindow(row.child);
        }
    }
}

/// Cancels any in-flight caption-button press (such as when the top-level window becomes
/// `WA_INACTIVE` mid-click) and releases capture only if owned by that press.
pub(super) fn cancel_press(parent: HWND) {
    let cancelled = ROWS.with_borrow_mut(|rows| rows.get_mut(&parent)?.pressed.take());
    if let Some((_, owner)) = cancelled {
        // SAFETY: release capture only when the cancelled press's owner still holds it.
        unsafe {
            if GetCapture() == owner {
                ReleaseCapture();
            }
        }
        hover(parent, 0);
    }
}

fn hit_point(parent: HWND, x: i32, y: i32) -> Option<LRESULT> {
    let (width, resize, fullscreen) = geometry(parent);
    let part = ROWS.with_borrow(|rows| {
        let row = rows.get(&parent)?;
        let cells = if row.width.abs_diff(width) <= 1 {
            &row.cells[..]
        } else {
            &[]
        };
        Some(chrome_hit::at(cells, x, y, width, resize, fullscreen))
    })?;
    Some(match part {
        Hit::Top => HTTOP,
        Hit::TopLeft => HTTOPLEFT,
        Hit::TopRight => HTTOPRIGHT,
        Hit::Caption => HTCAPTION,
        Hit::Minimize => HTMINBUTTON,
        Hit::Maximize => HTMAXBUTTON,
        Hit::Close => HTCLOSE,
        Hit::Client if fullscreen => HTCLIENT,
        Hit::Client => return None, // tao still owns the other three window edges and corners.
    } as isize)
}

pub(super) fn hit(parent: HWND, packed: LPARAM) -> Option<LRESULT> {
    let mut point = POINT {
        x: i32::from(packed as i16),
        y: i32::from((packed >> 16) as i16),
    };
    // SAFETY: signed screen coordinates from WM_NCHITTEST, transformed at the window's actual DPI.
    if unsafe { ScreenToClient(parent, &mut point) } == 0 {
        return None;
    }
    hit_point(parent, point.x, point.y)
}

fn hit_at_client(target: HWND, parent: HWND, packed: LPARAM) -> Option<LRESULT> {
    let mut point = POINT {
        x: i32::from(packed as i16),
        y: i32::from((packed >> 16) as i16),
    };
    // SAFETY: target and parent are live windows on this UI thread.
    if target != parent
        && (unsafe { ClientToScreen(target, &mut point) } == 0
            || unsafe { ScreenToClient(parent, &mut point) } == 0)
    {
        return None;
    }
    hit_point(parent, point.x, point.y)
}

fn button_at_client(target: HWND, parent: HWND, packed: LPARAM) -> Option<CaptionButton> {
    hit_at_client(target, parent, packed).and_then(|code| CaptionButton::from_hit(code as WPARAM))
}

fn emit_hover(id: Identity, name: Option<&'static str>) {
    #[cfg(not(test))]
    crate::page_push::detached(id, "window-chrome:hover", &[json!(name)]);
    #[cfg(test)]
    {
        let _ = id;
        tests::record_hover(name);
    }
}

fn hover(parent: HWND, button: WPARAM) {
    let name = CaptionButton::from_hit(button).map(CaptionButton::name);
    let change = ROWS.with_borrow_mut(|rows| {
        let row = rows.get_mut(&parent)?;
        if row.hover == name {
            return None;
        }
        row.hover = name;
        Some(row.identity)
    });
    if let Some(id) = change {
        emit_hover(id, name);
    }
}

fn pressed_for(parent: HWND, target: HWND) -> Option<CaptionButton> {
    ROWS.with_borrow(|rows| {
        rows.get(&parent)
            .and_then(|row| row.pressed)
            .filter(|(_, owner)| *owner == target)
            .map(|(button, _)| button)
    })
}

fn set_pressed(parent: HWND, pressed: Option<(CaptionButton, HWND)>) {
    ROWS.with_borrow_mut(|rows| {
        if let Some(row) = rows.get_mut(&parent) {
            row.pressed = pressed;
        }
    });
}

fn take_pressed(parent: HWND, target: HWND) -> Option<CaptionButton> {
    ROWS.with_borrow_mut(|rows| {
        let row = rows.get_mut(&parent)?;
        if row.pressed.is_none_or(|(_, owner)| owner != target) {
            return None;
        }
        row.pressed.take().map(|(button, _)| button)
    })
}

fn dispatch_caption_action(parent: HWND, button: CaptionButton) {
    // SAFETY: parent is the top-level app HWND on this UI thread. Posting the exact SC_* value
    // (low 4 bits zero) lets tao update its WindowFlags::MINIMIZED/MAXIMIZED state and routes
    // SC_CLOSE through WM_CLOSE -> WindowEvent::CloseRequested -> last_close::requested.
    unsafe {
        let command = button.sys_command(IsZoomed(parent) != 0);
        PostMessageW(parent, WM_SYSCOMMAND, command as WPARAM, 0);
    }
}

/// Toggles maximize/restore for a title-bar caption double-click via posted `WM_SYSCOMMAND`.
///
/// Posting avoids synchronous WndProc re-entrancy (where `DefWindowProcW` -> `WM_SIZE` hides
/// `MomoTitleBarInput` while its own WndProc is still on the stack), releases any stale capture
/// owned by the chrome child, and stays a no-op during an active modal drag (`in_size_move`),
/// native fullscreen, or non-maximizable windows.
fn toggle_caption_maximize(target: HWND, parent: HWND) {
    if is_in_size_move(parent) {
        return;
    }
    cancel_press(parent);
    // SAFETY: target and parent are live windows on this UI thread.
    unsafe {
        let captured = GetCapture();
        if !captured.is_null() && captured == target && target != parent {
            ReleaseCapture();
        }
        let style = GetWindowLongPtrW(parent, GWL_STYLE) as u32;
        let fullscreen = style & WS_SYSMENU == 0;
        if !fullscreen && style & WS_MAXIMIZEBOX != 0 {
            let command = if IsZoomed(parent) != 0 {
                SC_RESTORE
            } else {
                SC_MAXIMIZE
            };
            PostMessageW(parent, WM_SYSCOMMAND, command as WPARAM, 0);
        }
    }
}

/// Handles left-click tracking for Minimize, Maximize/Restore, and Close, plus caption
/// double-click maximize/restore on frameless windows.
///
/// `DefWindowProcW` ignores `WM_NCLBUTTONDOWN(HTMINBUTTON | HTMAXBUTTON | HTCLOSE)` on a
/// `decorations(false)` window whose `WM_NCCALCSIZE` returns 0 (its OS title bar rect is empty),
/// swallowing `WM_LBUTTONUP` without ever posting `WM_SYSCOMMAND`. Tracking capture here keeps
/// `WM_NCHITTEST` returning `HTMAXBUTTON` (for Windows 11 Snap Layouts) while making real clicks
/// operate the window and cancel cleanly when dragged off the button before release.
pub(super) fn handle_caption(
    target: HWND,
    parent: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> Option<LRESULT> {
    match msg {
        WM_NCLBUTTONDBLCLK if wp as u32 == HTCAPTION => {
            toggle_caption_maximize(target, parent);
            Some(0)
        }
        WM_LBUTTONDBLCLK
            if target != parent
                && hit_at_client(target, parent, lp) == Some(HTCAPTION as isize) =>
        {
            toggle_caption_maximize(target, parent);
            Some(0)
        }
        WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK => {
            let button = CaptionButton::from_hit(wp)?;
            set_pressed(parent, Some((button, target)));
            hover(parent, wp);
            // SAFETY: target is a live window on this UI thread.
            unsafe {
                SetCapture(target);
            }
            Some(0)
        }
        WM_MOUSEMOVE => {
            let pressed = pressed_for(parent, target)?;
            let current = button_at_client(target, parent, lp);
            hover(
                parent,
                if current == Some(pressed) {
                    pressed.hit_code() as WPARAM
                } else {
                    0
                },
            );
            Some(0)
        }
        WM_LBUTTONUP => {
            let pressed = take_pressed(parent, target)?;
            // SAFETY: release capture only while target still owns it, on this UI thread.
            unsafe {
                if GetCapture() == target {
                    ReleaseCapture();
                }
            }
            hover(parent, 0);
            if button_at_client(target, parent, lp) == Some(pressed) {
                dispatch_caption_action(parent, pressed);
            }
            Some(0)
        }
        WM_NCLBUTTONUP => {
            let button = CaptionButton::from_hit(wp)?;
            let Some(pressed) = take_pressed(parent, target) else {
                return Some(0);
            };
            // SAFETY: release capture only when this press's owner still holds it.
            unsafe {
                if GetCapture() == target {
                    ReleaseCapture();
                }
            }
            hover(parent, 0);
            if pressed == button && hit(parent, lp) == Some(button.hit_code() as isize) {
                dispatch_caption_action(parent, button);
            }
            Some(0)
        }
        WM_CAPTURECHANGED | WM_CANCELMODE => {
            if take_pressed(parent, target).is_some() {
                hover(parent, 0);
            }
            None
        }
        _ => None,
    }
}

unsafe extern "system" fn input(child: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // SAFETY: parent and child are on this UI thread. Caption buttons are tracked locally because
    // DefWindowProcW ignores them on frameless windows; all other non-client messages (drag, top
    // resize, caption double-click, system menu) forward to the top-level window procedure.
    unsafe {
        let parent = GetParent(child);
        if let Some(result) = handle_caption(child, parent, msg, wp, lp) {
            return result;
        }
        match msg {
            WM_NCHITTEST => return hit(parent, lp).unwrap_or(HTTRANSPARENT as isize),
            WM_NCMOUSEMOVE => {
                hover(parent, wp);
                TrackMouseEvent(&mut TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE | TME_NONCLIENT,
                    hwndTrack: child,
                    dwHoverTime: 0,
                });
                return SendMessageW(parent, msg, wp, lp);
            }
            WM_NCMOUSELEAVE => {
                hover(parent, 0);
                return SendMessageW(parent, msg, wp, lp);
            }
            WM_NCLBUTTONDOWN | WM_NCLBUTTONUP | WM_NCLBUTTONDBLCLK | WM_NCRBUTTONDOWN
            | WM_NCRBUTTONUP => {
                // Post rather than Send so modal drag/resize/menu loops (SC_MOVE, SC_SIZE,
                // TrackPopupMenu) and child hiding on WM_ENTERSIZEMOVE run from parent's message
                // loop after `input` returns, never synchronously nested inside `child`'s WndProc.
                let _ = PostMessageW(parent, msg, wp, lp);
                return 0;
            }
            _ => {}
        }
        DefWindowProcW(child, msg, wp, lp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        static HOVER_LOG: RefCell<Vec<Option<&'static str>>> = const { RefCell::new(Vec::new()) };
        static CLOSE_COUNT: RefCell<usize> = const { RefCell::new(0) };
        static SYS_COMMANDS: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
        static INTERCEPT_MOVE_SIZE: RefCell<bool> = const { RefCell::new(false) };
        static SHAPE_CALLS: RefCell<usize> = const { RefCell::new(0) };
        static SWP_CALLS: RefCell<usize> = const { RefCell::new(0) };
        static FAIL_NEXT_SWP: RefCell<bool> = const { RefCell::new(false) };
    }

    pub(super) fn record_shape() {
        SHAPE_CALLS.with_borrow_mut(|count| *count += 1);
    }

    pub(super) fn record_swp() {
        SWP_CALLS.with_borrow_mut(|count| *count += 1);
    }

    pub(super) fn take_fail_next_swp() -> bool {
        FAIL_NEXT_SWP.with_borrow_mut(|flag| std::mem::replace(flag, false))
    }

    fn take_shape_calls() -> usize {
        SHAPE_CALLS.with_borrow_mut(|count| std::mem::replace(count, 0))
    }

    fn take_swp_calls() -> usize {
        SWP_CALLS.with_borrow_mut(|count| std::mem::replace(count, 0))
    }

    pub(super) fn record_hover(name: Option<&'static str>) {
        HOVER_LOG.with_borrow_mut(|log| log.push(name));
    }

    fn take_hovers() -> Vec<Option<&'static str>> {
        HOVER_LOG.with_borrow_mut(std::mem::take)
    }

    fn take_closes() -> usize {
        CLOSE_COUNT.with_borrow_mut(|count| std::mem::replace(count, 0))
    }

    fn take_sys_commands() -> Vec<u32> {
        SYS_COMMANDS.with_borrow_mut(std::mem::take)
    }

    fn pack_point(x: i32, y: i32) -> LPARAM {
        ((((y as u16) as usize) << 16) | ((x as u16) as usize)) as LPARAM
    }

    fn screen_lparam(hwnd: HWND, cx: i32, cy: i32) -> LPARAM {
        let mut pt = POINT { x: cx, y: cy };
        // SAFETY: hwnd is our test window on this thread.
        assert_ne!(unsafe { ClientToScreen(hwnd, &mut pt) }, 0);
        pack_point(pt.x, pt.y)
    }

    fn pump_messages() {
        // SAFETY: drains queued messages for the current test thread without blocking.
        unsafe {
            let mut msg = std::mem::zeroed::<MSG>();
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    unsafe extern "system" fn frameless_parent_proc(
        hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
    ) -> LRESULT {
        if let Some(result) = handle_caption(hwnd, hwnd, msg, wp, lp) {
            return result;
        }
        match msg {
            WM_NCCALCSIZE => return 0,
            WM_NCHITTEST => {
                if let Some(result) = hit(hwnd, lp) {
                    return result;
                }
            }
            WM_ENTERSIZEMOVE => {
                enter_size_move(hwnd);
            }
            WM_EXITSIZEMOVE => {
                let result = unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
                exit_size_move(hwnd);
                return result;
            }
            WM_SIZE => {
                let result = unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
                resized(hwnd);
                return result;
            }
            WM_SYSCOMMAND => {
                let cmd = (wp as u32) & 0xfff0;
                SYS_COMMANDS.with_borrow_mut(|cmds| cmds.push(cmd));
                if INTERCEPT_MOVE_SIZE.with_borrow(|flag| *flag)
                    && (cmd == SC_MOVE || cmd == SC_SIZE)
                {
                    return 0;
                }
            }
            WM_ACTIVATE => {
                if (wp & 0xffff) as u32 == WA_INACTIVE {
                    cancel_press(hwnd);
                }
            }
            WM_CLOSE => {
                CLOSE_COUNT.with_borrow_mut(|count| *count += 1);
                return 0;
            }
            WM_DESTROY => forget(hwnd),
            _ => {}
        }
        unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
    }

    fn install_row_for_current_width(parent: HWND) -> (HWND, i32, i32, i32, i32) {
        let (actual, _, _) = geometry(parent);
        let scale = f64::from(unsafe { GetDpiForWindow(parent) }) / 96.0;
        let height = (36.0 * scale).round() as i32;
        let bw = (46.0 * scale).round() as i32;
        let close_l = actual - bw;
        let max_l = actual - 2 * bw;
        let min_l = actual - 3 * bw;
        let payload = json!({
            "width": actual,
            "height": height,
            "cells": [
                ["drag", 0, 0, actual, height],
                ["minimize", min_l, 0, max_l, height],
                ["maximize", max_l, 0, close_l, height],
                ["close", close_l, 0, actual, height]
            ]
        });
        layout(
            parent,
            Identity {
                wc: 1,
                win: Some(1),
                generation: 1,
            },
            &payload,
            1.0,
        )
        .expect("install title bar input row");
        let child = ROWS.with_borrow(|rows| rows.get(&parent).expect("row").child);
        let cy = height / 2;
        (
            child,
            (min_l + max_l) / 2,
            (max_l + close_l) / 2,
            (close_l + actual) / 2,
            cy,
        )
    }

    #[test]
    fn frameless_caption_buttons_minimize_maximize_restore_close_and_preserve_drag() {
        // SAFETY: creates and destroys a non-activating frameless test window on this thread.
        unsafe {
            let class = windows_sys::w!("MomoFramelessCaptionTest");
            let instance = GetModuleHandleW(null());
            static REGISTER: std::sync::Once = std::sync::Once::new();
            REGISTER.call_once(|| {
                RegisterClassW(&WNDCLASSW {
                    style: CS_DBLCLKS,
                    lpfnWndProc: Some(frameless_parent_proc),
                    hInstance: instance,
                    lpszClassName: class,
                    ..Default::default()
                });
            });
            let style = WS_CAPTION
                | WS_CLIPSIBLINGS
                | WS_SYSMENU
                | WS_SIZEBOX
                | WS_MAXIMIZEBOX
                | WS_MINIMIZEBOX;
            let ex_style =
                WS_EX_WINDOWEDGE | WS_EX_ACCEPTFILES | WS_EX_APPWINDOW | WS_EX_NOACTIVATE;
            let parent = CreateWindowExW(
                ex_style,
                class,
                windows_sys::w!("Momo Caption Test"),
                style,
                120,
                120,
                800,
                500,
                null_mut(),
                null_mut(),
                instance,
                null(),
            );
            assert!(!parent.is_null(), "CreateWindowExW failed: {}", error());
            ShowWindow(parent, SW_SHOWNOACTIVATE);
            pump_messages();

            let (child, min_x, _, _, cy) = install_row_for_current_width(parent);
            take_hovers();
            take_closes();
            take_sys_commands();

            // 1. Minimize click: WM_NCLBUTTONDOWN(HTMINBUTTON) -> WM_LBUTTONUP inside Minimize.
            let min_screen = screen_lparam(parent, min_x, cy);
            assert_eq!(
                SendMessageW(child, WM_NCHITTEST, 0, min_screen),
                HTMINBUTTON as isize
            );
            SendMessageW(child, WM_NCLBUTTONDOWN, HTMINBUTTON as WPARAM, min_screen);
            SendMessageW(child, WM_LBUTTONUP, 0, pack_point(min_x, cy));
            pump_messages();
            assert_ne!(IsIconic(parent), 0, "Minimize click must minimize HWND");
            ShowWindow(parent, SW_RESTORE);
            pump_messages();
            assert_eq!(IsIconic(parent), 0);

            // 2. Maximize click: WM_NCLBUTTONDOWN(HTMAXBUTTON) -> WM_LBUTTONUP inside Maximize.
            let (child, _, max_x, _, cy) = install_row_for_current_width(parent);
            let max_screen = screen_lparam(parent, max_x, cy);
            assert_eq!(
                SendMessageW(child, WM_NCHITTEST, 0, max_screen),
                HTMAXBUTTON as isize
            );
            SendMessageW(child, WM_NCLBUTTONDOWN, HTMAXBUTTON as WPARAM, max_screen);
            SendMessageW(child, WM_LBUTTONUP, 0, pack_point(max_x, cy));
            pump_messages();
            assert_ne!(IsZoomed(parent), 0, "Maximize click must maximize HWND");

            // 2b. While maximized, Fitts's-law top-right pixel (y=0) hits Close and closes cleanly.
            let (child, _, max_x, _, cy) = install_row_for_current_width(parent);
            let (max_width, _, _) = geometry(parent);
            let top_right_x = max_width - 1;
            let top_right_screen = screen_lparam(parent, top_right_x, 0);
            assert_eq!(
                SendMessageW(child, WM_NCHITTEST, 0, top_right_screen),
                HTCLOSE as isize
            );
            take_closes();
            SendMessageW(child, WM_NCLBUTTONDOWN, HTCLOSE as WPARAM, top_right_screen);
            SendMessageW(child, WM_LBUTTONUP, 0, pack_point(top_right_x, 0));
            pump_messages();
            assert_eq!(
                take_closes(),
                1,
                "Maximized top-right corner click must close HWND"
            );

            // 3. Rapid restore click (arrives as WM_NCLBUTTONDBLCLK when within double-click time).
            let max_screen = screen_lparam(parent, max_x, cy);
            SendMessageW(child, WM_NCLBUTTONDBLCLK, HTMAXBUTTON as WPARAM, max_screen);
            SendMessageW(child, WM_LBUTTONUP, 0, pack_point(max_x, cy));
            pump_messages();
            assert_eq!(IsZoomed(parent), 0, "Restore click must unmaximize HWND");

            // 4. Drag off Close (inside title bar or outside window) cancels; drag back still closes.
            let (child, _, _, close_x, cy) = install_row_for_current_width(parent);
            let close_screen = screen_lparam(parent, close_x, cy);
            take_hovers();
            take_closes();
            SendMessageW(child, WM_NCLBUTTONDOWN, HTCLOSE as WPARAM, close_screen);
            SendMessageW(child, WM_MOUSEMOVE, 0, pack_point(40, cy));
            SendMessageW(child, WM_LBUTTONUP, 0, pack_point(40, cy));
            pump_messages();
            assert_eq!(take_closes(), 0, "Dragging off Close must cancel close");
            assert_eq!(take_hovers(), vec![Some("close"), None]);

            SendMessageW(child, WM_NCLBUTTONDOWN, HTCLOSE as WPARAM, close_screen);
            SendMessageW(child, WM_MOUSEMOVE, 0, pack_point(-20, -20));
            SendMessageW(child, WM_LBUTTONUP, 0, pack_point(-20, -20));
            pump_messages();
            assert_eq!(
                take_closes(),
                0,
                "Releasing outside window must cancel close"
            );

            SendMessageW(child, WM_NCLBUTTONDOWN, HTCLOSE as WPARAM, close_screen);
            SendMessageW(child, WM_MOUSEMOVE, 0, pack_point(40, cy));
            SendMessageW(child, WM_MOUSEMOVE, 0, pack_point(close_x, cy));
            SendMessageW(child, WM_LBUTTONUP, 0, pack_point(close_x, cy));
            pump_messages();
            assert_eq!(
                take_closes(),
                1,
                "Releasing back on Close must send WM_CLOSE"
            );
            assert_eq!(
                take_hovers(),
                vec![
                    Some("close"),
                    None,
                    Some("close"),
                    None,
                    Some("close"),
                    None
                ]
            );

            // 5. Capture cancellation and stray WM_NCLBUTTONUP never close; paired NC click & parent-direct click do.
            SendMessageW(child, WM_NCLBUTTONDOWN, HTCLOSE as WPARAM, close_screen);
            SendMessageW(child, WM_CANCELMODE, 0, 0);
            SendMessageW(child, WM_NCLBUTTONUP, HTCLOSE as WPARAM, close_screen);
            pump_messages();
            assert_eq!(take_closes(), 0, "Cancelled press must not close");

            SendMessageW(child, WM_NCLBUTTONUP, HTCLOSE as WPARAM, close_screen);
            pump_messages();
            assert_eq!(take_closes(), 0, "Stray WM_NCLBUTTONUP must not close");

            SendMessageW(child, WM_NCLBUTTONDOWN, HTCLOSE as WPARAM, close_screen);
            SendMessageW(child, WM_NCLBUTTONUP, HTCLOSE as WPARAM, close_screen);
            pump_messages();
            assert_eq!(
                take_closes(),
                1,
                "Paired WM_NCLBUTTONDOWN/UP on Close must send WM_CLOSE"
            );

            SendMessageW(parent, WM_NCLBUTTONDOWN, HTCLOSE as WPARAM, close_screen);
            SendMessageW(parent, WM_LBUTTONUP, 0, pack_point(close_x, cy));
            pump_messages();
            assert_eq!(
                take_closes(),
                1,
                "Direct parent NC caption click must send WM_CLOSE"
            );

            // 5b. Cross-HWND ownership: parent WM_NCLBUTTONUP cannot consume child's press or capture.
            SendMessageW(child, WM_NCLBUTTONDOWN, HTCLOSE as WPARAM, close_screen);
            assert_eq!(GetCapture(), child);
            SendMessageW(parent, WM_NCLBUTTONUP, HTCLOSE as WPARAM, close_screen);
            pump_messages();
            assert_eq!(
                take_closes(),
                0,
                "Parent WM_NCLBUTTONUP must not consume child's caption press"
            );
            assert_eq!(
                GetCapture(),
                child,
                "Parent WM_NCLBUTTONUP must not release child's capture"
            );
            SendMessageW(child, WM_LBUTTONUP, 0, pack_point(close_x, cy));
            pump_messages();
            assert_eq!(take_closes(), 1);
            assert!(GetCapture().is_null());

            // 5c. WA_INACTIVE cancels an in-flight caption press, clears hover, and releases capture.
            take_hovers();
            SendMessageW(child, WM_NCLBUTTONDOWN, HTCLOSE as WPARAM, close_screen);
            assert_eq!(GetCapture(), child);
            SendMessageW(parent, WM_ACTIVATE, WA_INACTIVE as WPARAM, 0);
            assert!(
                GetCapture().is_null(),
                "WA_INACTIVE must release caption button capture"
            );
            assert_eq!(take_hovers(), vec![Some("close"), None]);
            SendMessageW(child, WM_LBUTTONUP, 0, pack_point(close_x, cy));
            SendMessageW(child, WM_NCLBUTTONUP, HTCLOSE as WPARAM, close_screen);
            pump_messages();
            assert_eq!(
                take_closes(),
                0,
                "Release after WA_INACTIVE must not trigger close"
            );

            // 5d. Stray WM_NCLBUTTONUP and navigation forget() must preserve unrelated parent capture.
            SetCapture(parent);
            assert_eq!(GetCapture(), parent);
            SendMessageW(parent, WM_NCLBUTTONUP, HTCLOSE as WPARAM, close_screen);
            assert_eq!(
                GetCapture(),
                parent,
                "Stray WM_NCLBUTTONUP must not release unrelated capture"
            );
            forget(parent);
            assert_eq!(
                GetCapture(),
                parent,
                "forget() must not release unrelated capture held by parent"
            );
            ReleaseCapture();
            assert!(GetCapture().is_null());
            let (child, _, _, _, cy) = install_row_for_current_width(parent);

            // 6. Empty title bar drag, top-edge resize, and double-click maximize still work.
            let drag_screen = screen_lparam(parent, 120, cy);
            assert_eq!(
                SendMessageW(child, WM_NCHITTEST, 0, drag_screen),
                HTCAPTION as isize
            );
            take_sys_commands();
            INTERCEPT_MOVE_SIZE.with_borrow_mut(|flag| *flag = true);
            SendMessageW(child, WM_NCLBUTTONDOWN, HTCAPTION as WPARAM, drag_screen);
            SendMessageW(child, WM_NCLBUTTONDOWN, HTTOP as WPARAM, drag_screen);
            pump_messages();
            INTERCEPT_MOVE_SIZE.with_borrow_mut(|flag| *flag = false);
            assert_eq!(take_sys_commands(), vec![SC_MOVE, SC_SIZE]);

            SendMessageW(child, WM_NCLBUTTONDBLCLK, HTCAPTION as WPARAM, drag_screen);
            pump_messages();
            assert_ne!(
                IsZoomed(parent),
                0,
                "Title bar double-click must maximize HWND"
            );
            SendMessageW(child, WM_NCLBUTTONDBLCLK, HTCAPTION as WPARAM, drag_screen);
            pump_messages();
            assert_eq!(
                IsZoomed(parent),
                0,
                "Title bar double-click must restore HWND"
            );

            DestroyWindow(parent);
            pump_messages();
        }
    }

    #[test]
    fn invalid_payloads_never_install_a_partial_input_mask() {
        let row = chrome_hit::RowBounds {
            width: 1000,
            scale: 1.5,
        };
        let payload = |cells| json!({"width": 1000, "height": 54, "cells": cells});
        assert!(parse(&payload(json!([["close", 931, 0, 1000, 54]])), &row).is_ok());
        let mut cells = vec![json!(["drag", 0, 0, 1000, 54]); 2048];
        cells.push(json!(["close", 931, 0, 1000, 54]));
        assert!(parse(&payload(Value::Array(cells)), &row).is_err());
        for invalid in [
            json!(["drag", 0, 0, 1000, 55]),
            json!(["close", 0, 0, 1000, 54]),
            json!(["client", 5, 1, 3, 4]),
        ] {
            assert!(parse(&payload(json!([["drag", 0, 0, 1000, 54], invalid])), &row).is_err());
        }
    }

    #[test]
    fn fractional_dpi_payload_parses_and_skips_overflow_slivers() {
        let row = chrome_hit::RowBounds {
            width: 1232,
            scale: 1.25,
        };
        let payload = json!({
            "width": 1233,
            "height": 45,
            "cells": [
                ["drag", 0, 0, 1233, 45],
                ["client", 1232, 0, 1233, 45],
                ["minimize", 1061, 0, 1118, 45],
                ["maximize", 1118, 0, 1176, 45],
                ["close", 1176, 0, 1233, 45]
            ]
        });
        let (width, height, cells) = parse(&payload, &row).unwrap();
        assert_eq!((width, height, cells.len()), (1232, 45, 4));
        assert_eq!(
            chrome_hit::at(&cells, 1147, 22, width, 5, false),
            Hit::Maximize
        );
        assert_eq!(
            chrome_hit::at(&cells, 1204, 22, width, 5, false),
            Hit::Close
        );
    }

    #[test]
    fn rapid_resizes_and_redundant_layouts_never_spam_swp_or_set_window_rgn() {
        // SAFETY: creates and destroys a non-activating frameless test window on this thread.
        unsafe {
            let class = windows_sys::w!("MomoFramelessResizeTest");
            let instance = GetModuleHandleW(null());
            static REGISTER: std::sync::Once = std::sync::Once::new();
            REGISTER.call_once(|| {
                RegisterClassW(&WNDCLASSW {
                    style: CS_DBLCLKS,
                    lpfnWndProc: Some(frameless_parent_proc),
                    hInstance: instance,
                    lpszClassName: class,
                    ..Default::default()
                });
            });
            let style = WS_CAPTION
                | WS_CLIPSIBLINGS
                | WS_SYSMENU
                | WS_SIZEBOX
                | WS_MAXIMIZEBOX
                | WS_MINIMIZEBOX;
            let ex_style =
                WS_EX_WINDOWEDGE | WS_EX_ACCEPTFILES | WS_EX_APPWINDOW | WS_EX_NOACTIVATE;
            let parent = CreateWindowExW(
                ex_style,
                class,
                windows_sys::w!("Momo Resize Test"),
                style,
                100,
                100,
                820,
                520,
                null_mut(),
                null_mut(),
                instance,
                null(),
            );
            assert!(!parent.is_null(), "CreateWindowExW failed: {}", error());
            ShowWindow(parent, SW_SHOWNOACTIVATE);
            pump_messages();

            // 1. Initial layout installs shape once and positions child in a single SetWindowPos.
            take_shape_calls();
            take_swp_calls();
            let _ = install_row_for_current_width(parent);
            assert_eq!(take_shape_calls(), 1);
            assert_eq!(take_swp_calls(), 1);

            // 2. Redundant identical layout calls do zero SetWindowRgn and zero SetWindowPos.
            for _ in 0..10 {
                let _ = install_row_for_current_width(parent);
            }
            assert_eq!(take_shape_calls(), 0);
            assert_eq!(take_swp_calls(), 0);

            // 3. Modal drag resize (WM_ENTERSIZEMOVE -> 40 rapid resizes + mid-drag layouts -> WM_EXITSIZEMOVE):
            // child hides once on enter and stays quiet for all 40 intermediate WM_SIZE frames.
            SendMessageW(parent, WM_ENTERSIZEMOVE, 0, 0);
            for i in 0..40 {
                let w = 840 + (i % 15) * 20;
                let h = 520 + (i % 10) * 15;
                SetWindowPos(
                    parent,
                    null_mut(),
                    100,
                    100,
                    w,
                    h,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                // Mid-drag stale layout call must be deferred cleanly (zero GDI/SWP work)
                // so the page knows not to cache it as applied.
                let stale = json!({"width": 820, "height": 36, "cells": [["drag", 0, 0, 820, 36]]});
                assert_eq!(
                    layout(
                        parent,
                        Identity {
                            wc: 1,
                            win: Some(1),
                            generation: 1,
                        },
                        &stale,
                        1.0,
                    ),
                    Ok(LayoutOutcome::Deferred)
                );
            }
            assert_eq!(take_shape_calls(), 0, "no SetWindowRgn during active drag");
            assert_eq!(
                take_swp_calls(),
                1,
                "only the single hide on WM_ENTERSIZEMOVE across 40 drag resizes"
            );

            SendMessageW(parent, WM_EXITSIZEMOVE, 0, 0);
            pump_messages();

            // 4. After settling, re-installing row restores Snap Layouts (HTMAXBUTTON) and caption clicks.
            let (child, _, max_x, close_x, cy) = install_row_for_current_width(parent);
            let max_screen = screen_lparam(parent, max_x, cy);
            assert_eq!(
                SendMessageW(child, WM_NCHITTEST, 0, max_screen),
                HTMAXBUTTON as isize
            );
            let close_screen = screen_lparam(parent, close_x, cy);
            assert_eq!(
                SendMessageW(child, WM_NCHITTEST, 0, close_screen),
                HTCLOSE as isize
            );
            take_closes();
            SendMessageW(child, WM_NCLBUTTONDOWN, HTCLOSE as WPARAM, close_screen);
            SendMessageW(child, WM_LBUTTONUP, 0, pack_point(close_x, cy));
            pump_messages();
            assert_eq!(take_closes(), 1, "Close click works after rapid resize");

            // 5. Programmatic resize burst outside WM_ENTERSIZEMOVE hides child once, not N times.
            let (settled_w, _, _) = geometry(parent);
            take_shape_calls();
            take_swp_calls();
            for i in 1..=20 {
                SetWindowPos(
                    parent,
                    null_mut(),
                    100,
                    100,
                    settled_w + 40 + i * 15,
                    600 + i * 10,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            assert_eq!(take_shape_calls(), 0);
            assert_eq!(
                take_swp_calls(),
                1,
                "programmatic resize burst hides child once instead of 20 times"
            );

            DestroyWindow(parent);
            pump_messages();
        }
    }

    #[test]
    fn failed_swp_after_reshape_clears_cached_row_so_retry_back_to_prior_geometry_is_not_skipped() {
        // SAFETY: creates and destroys a non-activating frameless test window on this thread.
        unsafe {
            let class = windows_sys::w!("MomoFramelessRetryTest");
            let instance = GetModuleHandleW(null());
            static REGISTER: std::sync::Once = std::sync::Once::new();
            REGISTER.call_once(|| {
                RegisterClassW(&WNDCLASSW {
                    style: CS_DBLCLKS,
                    lpfnWndProc: Some(frameless_parent_proc),
                    hInstance: instance,
                    lpszClassName: class,
                    ..Default::default()
                });
            });
            let style = WS_CAPTION
                | WS_CLIPSIBLINGS
                | WS_SYSMENU
                | WS_SIZEBOX
                | WS_MAXIMIZEBOX
                | WS_MINIMIZEBOX;
            let ex_style =
                WS_EX_WINDOWEDGE | WS_EX_ACCEPTFILES | WS_EX_APPWINDOW | WS_EX_NOACTIVATE;
            let parent = CreateWindowExW(
                ex_style,
                class,
                windows_sys::w!("Momo Retry Test"),
                style,
                120,
                120,
                820,
                520,
                null_mut(),
                null_mut(),
                instance,
                null(),
            );
            assert!(!parent.is_null(), "CreateWindowExW failed: {}", error());
            ShowWindow(parent, SW_SHOWNOACTIVATE);
            pump_messages();

            let (actual, _, _) = geometry(parent);
            let scale = f64::from(GetDpiForWindow(parent)) / 96.0;
            let height = (36.0 * scale).round() as i32;
            let bw = (46.0 * scale).round() as i32;
            let id = Identity {
                wc: 1,
                win: Some(1),
                generation: 1,
            };
            let payload_a = json!({
                "width": actual,
                "height": height,
                "cells": [
                    ["drag", 0, 0, actual, height],
                    ["close", actual - bw, 0, actual, height]
                ]
            });
            let payload_b = json!({
                "width": actual,
                "height": height,
                "cells": [
                    ["drag", 0, 0, actual, height],
                    ["client", 0, 0, 120, height],
                    ["close", actual - bw, 0, actual, height]
                ]
            });

            // 1. Install geometry A.
            assert_eq!(
                layout(parent, id, &payload_a, 1.0),
                Ok(LayoutOutcome::Applied)
            );
            assert!(ROWS.with_borrow(|rows| rows.contains_key(&parent)));

            // 2. Reshape to geometry B, then fail SetWindowPos -> cached row must be cleared.
            take_shape_calls();
            take_swp_calls();
            FAIL_NEXT_SWP.with_borrow_mut(|flag| *flag = true);
            assert!(layout(parent, id, &payload_b, 1.0).is_err());
            assert_eq!(take_shape_calls(), 1, "B reshaped before SWP failed");
            assert_eq!(take_swp_calls(), 1);
            assert!(
                ROWS.with_borrow(|rows| !rows.contains_key(&parent)),
                "stale cache A must be cleared after failed SWP following reshape"
            );

            // 3. Retry back to geometry A: must NOT be skipped as a cache hit.
            assert_eq!(
                layout(parent, id, &payload_a, 1.0),
                Ok(LayoutOutcome::Applied)
            );
            assert_eq!(take_shape_calls(), 1, "retry back to A must re-apply shape");
            assert_eq!(
                take_swp_calls(),
                1,
                "retry back to A must re-apply SetWindowPos"
            );

            DestroyWindow(parent);
            pump_messages();
        }
    }

    #[test]
    fn caption_double_click_posts_syscommand_releases_capture_and_guards_size_move() {
        // SAFETY: creates and destroys a non-activating frameless test window on this thread.
        unsafe {
            let class = windows_sys::w!("MomoFramelessDblClickTest");
            let instance = GetModuleHandleW(null());
            static REGISTER: std::sync::Once = std::sync::Once::new();
            REGISTER.call_once(|| {
                RegisterClassW(&WNDCLASSW {
                    style: CS_DBLCLKS,
                    lpfnWndProc: Some(frameless_parent_proc),
                    hInstance: instance,
                    lpszClassName: class,
                    ..Default::default()
                });
            });
            let style = WS_CAPTION
                | WS_CLIPSIBLINGS
                | WS_SYSMENU
                | WS_SIZEBOX
                | WS_MAXIMIZEBOX
                | WS_MINIMIZEBOX;
            let ex_style =
                WS_EX_WINDOWEDGE | WS_EX_ACCEPTFILES | WS_EX_APPWINDOW | WS_EX_NOACTIVATE;
            let parent = CreateWindowExW(
                ex_style,
                class,
                windows_sys::w!("Momo Double Click Test"),
                style,
                140,
                140,
                820,
                520,
                null_mut(),
                null_mut(),
                instance,
                null(),
            );
            assert!(!parent.is_null(), "CreateWindowExW failed: {}", error());
            ShowWindow(parent, SW_SHOWNOACTIVATE);
            pump_messages();

            let (child, _, _, _, cy) = install_row_for_current_width(parent);
            let drag_screen = screen_lparam(parent, 160, cy);
            take_sys_commands();

            // 1. WM_NCLBUTTONDBLCLK(HTCAPTION) posts WM_SYSCOMMAND asynchronously (no synchronous
            //    re-entrancy inside `child`'s WndProc) and toggles cleanly across 6 consecutive cycles.
            for cycle in 1..=6 {
                let expect_zoomed = cycle % 2 == 1;
                let was_zoomed = IsZoomed(parent) != 0;
                assert_ne!(was_zoomed, expect_zoomed);
                SendMessageW(child, WM_NCLBUTTONDBLCLK, HTCAPTION as WPARAM, drag_screen);
                assert_eq!(
                    IsZoomed(parent) != 0,
                    was_zoomed,
                    "cycle {cycle}: toggle must be posted asynchronously, not run re-entrantly"
                );
                pump_messages();
                assert_eq!(
                    IsZoomed(parent) != 0,
                    expect_zoomed,
                    "cycle {cycle}: IsZoomed must flip after pumping posted WM_SYSCOMMAND"
                );
                let _ = install_row_for_current_width(parent);
            }
            assert_eq!(
                take_sys_commands(),
                vec![
                    SC_MAXIMIZE,
                    SC_RESTORE,
                    SC_MAXIMIZE,
                    SC_RESTORE,
                    SC_MAXIMIZE,
                    SC_RESTORE
                ]
            );

            // 2. WM_LBUTTONDBLCLK on child caption region toggles; WM_LBUTTONDBLCLK on parent client does not.
            let (child, _, _, _, cy) = install_row_for_current_width(parent);
            SendMessageW(child, WM_LBUTTONDBLCLK, 0, pack_point(160, cy));
            pump_messages();
            assert_ne!(
                IsZoomed(parent),
                0,
                "WM_LBUTTONDBLCLK on child caption must maximize"
            );
            let _ = install_row_for_current_width(parent);
            SendMessageW(parent, WM_LBUTTONDBLCLK, 0, pack_point(160, cy));
            pump_messages();
            assert_ne!(
                IsZoomed(parent),
                0,
                "WM_LBUTTONDBLCLK on parent client area must never toggle maximize"
            );
            SendMessageW(parent, WM_NCLBUTTONDBLCLK, HTCAPTION as WPARAM, drag_screen);
            pump_messages();
            assert_eq!(
                IsZoomed(parent),
                0,
                "Direct parent WM_NCLBUTTONDBLCLK(HTCAPTION) must restore"
            );

            // 3. Stale child capture is released on caption double-click; unrelated parent capture stays intact.
            let (child, _, _, _, _cy) = install_row_for_current_width(parent);
            SetCapture(child);
            assert_eq!(GetCapture(), child);
            SendMessageW(child, WM_NCLBUTTONDBLCLK, HTCAPTION as WPARAM, drag_screen);
            assert!(
                GetCapture().is_null(),
                "Stale child capture must be released before toggling maximize"
            );
            pump_messages();
            assert_ne!(IsZoomed(parent), 0);

            let _ = install_row_for_current_width(parent);
            SetCapture(parent);
            SendMessageW(parent, WM_NCLBUTTONDBLCLK, HTCAPTION as WPARAM, drag_screen);
            assert_eq!(
                GetCapture(),
                parent,
                "Unrelated parent capture must not be released by caption double-click"
            );
            ReleaseCapture();
            pump_messages();
            assert_eq!(IsZoomed(parent), 0);

            // 4. While in_size_move is active, caption double-click is ignored cleanly.
            let (child, _, _, _, cy) = install_row_for_current_width(parent);
            let drag_screen = screen_lparam(parent, 160, cy);
            take_sys_commands();
            SendMessageW(parent, WM_ENTERSIZEMOVE, 0, 0);
            SendMessageW(child, WM_NCLBUTTONDBLCLK, HTCAPTION as WPARAM, drag_screen);
            pump_messages();
            assert!(
                take_sys_commands().is_empty(),
                "Caption double-click must be a no-op during active modal size/move"
            );
            assert_eq!(IsZoomed(parent), 0);
            SendMessageW(parent, WM_EXITSIZEMOVE, 0, 0);
            pump_messages();

            // After WM_EXITSIZEMOVE, caption double-click works again.
            SendMessageW(child, WM_NCLBUTTONDBLCLK, HTCAPTION as WPARAM, drag_screen);
            pump_messages();
            assert_ne!(IsZoomed(parent), 0);

            DestroyWindow(parent);
            pump_messages();
        }
    }
}
