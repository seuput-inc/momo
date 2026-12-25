//! Windows: the boot shell (scripts/boot-shell.ts, the page's first frame) drawn natively while WebView2 starts. A
//! cold WebView2 start can take most of a minute before its browser process even runs, all of it inside the host's
//! `build` of the window (no-loading-screens › Native boot shell), so the window shows and is drawn from here, as
//! soon as wry's WebView container exists, instead of staying hidden or one flat colour.
//!
//! wry puts the WebView in a container child window (`WRY_WEBVIEW`, no background brush) and creates WebView2's own
//! window inside it once the controller exists. That window is transparent until the page's first paint
//! (main.rs `ready_to_show`), so the drawing shows through it until the page's own frame replaces it, and is never
//! seen again after that: it needs no teardown.
//!
//! What is drawn, in the page's colours (src/shared/window-background.json `bootShell`, pinned to the stylesheet by
//! tokens.test.ts) and geometry (src/shared/boot-shell-geometry.json, pinned by boot-shell-geometry.test.ts): the
//! rail and sidebar band (the list at the width and visibility the `sidebarWidth`/`sidebarVisible` prefs left it, the
//! rail always), the side panel's column where the window is wide enough to open with it, the composer box, and the
//! Momo Peach-Orb mark between the top bar and the composer. The skeleton bars inside them are left out: they
//! shimmer in the page.
#![allow(unsafe_code)]

use crate::relock::Relock;
use std::path::Path;
use std::sync::Mutex;
use std::time::Instant;

use serde::Deserialize;
use serde_json::{Value, json};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, BitBlt, CreateCompatibleDC, CreateDIBSection,
    CreatePen, CreateSolidBrush, DIB_RGB_COLORS, DeleteDC, DeleteObject, EndPaint, FillRect,
    GdiFlush, GetDC, HDC, HGDIOBJ, PAINTSTRUCT, PS_SOLID, Polygon, ReleaseDC, RoundRect, SRCCOPY,
    SelectObject,
};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CBT_CREATEWNDW, CallNextHookEx, CallWindowProcW, DefWindowProcW, GWLP_WNDPROC, GetClassNameW,
    GetClientRect, HCBT_CREATEWND, HHOOK, SW_SHOW, SW_SHOWMAXIMIZED, SW_SHOWNOACTIVATE,
    SetWindowLongPtrW, SetWindowsHookExW, ShowWindow, UnhookWindowsHookEx, WH_CBT, WM_ERASEBKGND,
    WM_NCDESTROY, WM_PAINT, WNDPROC,
};

use crate::log;

const GEOMETRY: &str = include_str!("../../../../../src/shared/boot-shell-geometry.json");
const COLOURS: &str = include_str!("../../../../../src/shared/window-background.json");

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "camelCase")]
struct SidebarWidth {
    min: f64,
    max: f64,
    default: f64,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "camelCase")]
struct PanelWidth {
    min: f64,
    max: f64,
    default: f64,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "camelCase")]
struct ColumnPad {
    min: f64,
    share: f64,
    max: f64,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "camelCase")]
struct ComposerBox {
    desktop: f64,
}

/// Momo Peach-Orb silhouette on its 512-unit grid centred at the origin (sampled from `BRAND_MARK.full`).
#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Mark {
    color: String,
    points: Vec<[f64; 2]>,
}

#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Geometry {
    sidebar_width: SidebarWidth,
    rail_px: f64,
    panel_width: PanelWidth,
    panel_open_min_px: f64,
    session_min_px: f64,
    composer_box_px: ComposerBox,
    topbar_px: f64,
    composer_gap_px: f64,
    composer_bottom_px: f64,
    composer_radius_px: f64,
    column_reading_px: f64,
    column_pad_px: ColumnPad,
    scrollbar_px: f64,
    mark_px: f64,
    mica_sidebar_share: f64,
    mark: Mark,
}

impl Geometry {
    fn parse() -> Option<Self> {
        serde_json::from_str(GEOMETRY).ok()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Fill {
    Background,
    Surface,
    TitleBar,
    Border,
    Field,
}

/// A shape in DIP: a rectangle with all four corners rounded by `radius`, filled, with a 1 DIP `outline` if any.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Shape {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    radius: f64,
    fill: Fill,
    outline: Option<Fill>,
}

impl Shape {
    fn rect(x: f64, y: f64, w: f64, h: f64, fill: Fill) -> Self {
        Self {
            x,
            y,
            w,
            h,
            radius: 0.0,
            fill,
            outline: None,
        }
    }
}

/// The boot shell's drawable geometry in DIP: rectangular chrome plus the optional centred Peach-Orb polygon.
struct Scene {
    shapes: Vec<Shape>,
    mark: Option<Vec<(f64, f64)>>,
}

/// What docks on either side of the sessions, as the prefs left it.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Sides {
    /// The docked list's width, `None` when it was left collapsed.
    list: Option<f64>,
    /// The side panel's width; it shows from `panelOpenMinPx` up.
    panel: f64,
    panel_left: bool,
}

/// The boot shell's shapes for a `width` × `height` DIP client area, back to front. The 40 DIP rail (`railPx`,
/// layout/sidebar/SidebarRail.tsx) is drawn
/// either way, in the same band as the list, each with its `border-r`.
fn layout(g: &Geometry, width: f64, height: f64, sides: Sides) -> Scene {
    let mut shapes = vec![Shape::rect(0.0, 0.0, width, height, Fill::Background)];
    let top = g.topbar_px.min(height);
    shapes.push(Shape::rect(0.0, 0.0, width, top, Fill::TitleBar));
    shapes.push(Shape::rect(0.0, top - 1.0, width, 1.0, Fill::Border));
    let rail = g.rail_px.min(width);
    // The list as the app fits it (layout/side-widths.ts): its chosen width in its range, no wider than leaves the
    // session `sessionMinPx` beside the rail, never under its minimum, never past the window. Where the panel shows, it
    // gives way before the list does.
    let list = sides.list.map_or(0.0, |w| {
        w.clamp(g.sidebar_width.min, g.sidebar_width.max)
            .min(width - rail - g.session_min_px)
            .max(g.sidebar_width.min)
            .min(width - rail)
    });
    let panel = if width >= g.panel_open_min_px {
        sides
            .panel
            .clamp(g.panel_width.min, g.panel_width.max)
            .min(width - rail - list - g.session_min_px)
            .max(g.panel_width.min)
    } else {
        0.0
    };
    let band = rail + list;
    let main_x = band + if sides.panel_left { panel } else { 0.0 };
    // One band (the Mica tint finds it as the first Surface), then each column's `border-r` inside its width.
    shapes.push(Shape::rect(0.0, top, band, height - top, Fill::Surface));
    shapes.push(Shape::rect(
        rail - 1.0,
        top,
        1.0,
        height - top,
        Fill::Border,
    ));
    if list > 0.0 {
        shapes.push(Shape::rect(
            band - 1.0,
            top,
            1.0,
            height - top,
            Fill::Border,
        ));
    }
    let main_w = width - band - panel;
    // The panel's column on its side, its border towards the sessions; the Mica tint is the band's alone.
    if panel > 0.0 {
        let (x, border) = if sides.panel_left {
            (band, main_x - 1.0)
        } else {
            (width - panel, width - panel)
        };
        shapes.push(Shape::rect(x, top, panel, height - top, Fill::Surface));
        shapes.push(Shape::rect(border, top, 1.0, height - top, Fill::Border));
    }
    // .omp-composer-region keeps the scrollbar's width free on its right; .omp-composer-shell is the reading column
    // plus its pad on each side, centred in what is left, and the box fills the shell inside the pad.
    let region_w = (main_w - g.scrollbar_px).max(0.0);
    let pad = (g.column_pad_px.share * main_w).clamp(g.column_pad_px.min, g.column_pad_px.max);
    let shell_w = region_w.min(g.column_reading_px + 2.0 * pad);
    let box_w = shell_w - 2.0 * pad;
    let box_h = g.composer_box_px.desktop;
    let box_y = height - g.composer_bottom_px - box_h;
    if box_w > 0.0 && box_y > g.topbar_px {
        shapes.push(Shape {
            x: main_x + (region_w - shell_w) / 2.0 + pad,
            y: box_y,
            w: box_w,
            h: box_h,
            radius: g.composer_radius_px,
            fill: Fill::Field,
            outline: Some(Fill::Border),
        });
    }
    // The mark is centred in the pane between the top bar and the empty region above the composer.
    let mark_top = g.topbar_px;
    let mark_bottom = box_y - g.composer_gap_px;
    let mark =
        if mark_bottom - mark_top >= g.mark_px && main_w >= g.mark_px && g.mark.points.len() >= 3 {
            let centre = (main_x + main_w / 2.0, (mark_top + mark_bottom) / 2.0);
            Some(mark_polygon(&g.mark, g.mark_px / 512.0, centre))
        } else {
            None
        };
    Scene { shapes, mark }
}

/// The Peach-Orb contour (`boot-shell-geometry.json`) scaled by `k` around `centre`.
fn mark_polygon(m: &Mark, k: f64, (cx, cy): (f64, f64)) -> Vec<(f64, f64)> {
    m.points
        .iter()
        .map(|&[x, y]| (cx + x * k, cy + y * k))
        .collect()
}

/// The sides the page will open with: `sidebarVisible`, `sidebarWidth`, `gui.panelWidth` and `panelSide` of
/// `<userData>/prefs.json`, as the renderer reads them (a missing width is the first-run default).
fn sides_from_prefs(prefs: &Value, g: &Geometry) -> Sides {
    let list = (prefs["sidebarVisible"] != Value::Bool(false)).then(|| {
        prefs["sidebarWidth"]
            .as_f64()
            .unwrap_or(g.sidebar_width.default)
    });
    Sides {
        list,
        panel: prefs["gui.panelWidth"]
            .as_f64()
            .unwrap_or(g.panel_width.default),
        panel_left: prefs["panelSide"] == "left",
    }
}

/// `COLORREF`s of each fill in one scheme.
#[derive(Clone, Copy)]
struct Palette {
    fills: [u32; 5],
    mark: u32,
    /// Opacity of the sidebar band: under the Mica backdrop the page tints it over the backdrop (`micaSidebarShare`).
    sidebar_alpha: u8,
}

impl Palette {
    fn parse(dark: bool, mica: bool, geometry: &Geometry) -> Option<Self> {
        let colours: Value = serde_json::from_str(COLOURS).ok()?;
        let scheme = if dark { "dark" } else { "light" };
        let boot = &colours["bootShell"][scheme];
        let colour = |value: &Value| colorref(value.as_str()?);
        Some(Self {
            fills: [
                colour(&colours[scheme])?,
                colour(&boot["surface"])?,
                colour(&boot["surface"])?,
                colour(&boot["border"])?,
                colour(&boot["field"])?,
            ],
            mark: colorref(&geometry.mark.color)?,
            sidebar_alpha: if mica {
                (geometry.mica_sidebar_share * 255.0).round() as u8
            } else {
                255
            },
        })
    }

    fn of(&self, fill: Fill) -> u32 {
        self.fills[fill as usize]
    }
}

fn colorref(hex: &str) -> Option<u32> {
    let digits = hex.strip_prefix('#').filter(|digits| digits.len() == 6)?;
    let rgb = u32::from_str_radix(digits, 16).ok()?;
    Some(((rgb & 0xff) << 16) | (rgb & 0xff00) | (rgb >> 16))
}

/// How the window may show while its WebView is being made (`app_window` `first_show`), before Tauri hands it back.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EarlyShow {
    /// `show`: activated, maximized when its launch asked for it.
    Show { maximize: bool },
    /// `showInactive`: behind the active window.
    Inactive,
}

impl EarlyShow {
    /// The early show for a window `op` first shows with, if it has one: a minimized or hidden window, and a maximized
    /// one that must not take activation, wait for Tauri.
    pub fn for_first_show(op: Option<&str>, maximize: bool) -> Option<Self> {
        match op {
            Some("show") => Some(Self::Show { maximize }),
            Some("showInactive") if !maximize => Some(Self::Inactive),
            _ => None,
        }
    }
}

/// What the window being built will draw, waiting for its container to be created.
struct Pending {
    wc: u64,
    /// `window.boot_shell`'s fields known before the window exists.
    fields: Value,
    geometry: Geometry,
    palette: Palette,
    sides: Sides,
    show: Option<EarlyShow>,
    armed: Instant,
    shown: bool,
}

struct Painting {
    wc: u64,
    hwnd: isize,
    previous: WNDPROC,
    geometry: Geometry,
    palette: Palette,
    sides: Sides,
    painted: bool,
    /// Once the real page has painted (`ready_to_show`), never run the full-window boot DIB
    /// software renderer again on subsequent resize `WM_PAINT` messages.
    retired: bool,
}

static PENDING: Mutex<Option<Pending>> = Mutex::new(None);
static PAINTINGS: Mutex<Vec<Painting>> = Mutex::new(Vec::new());

/// The boot shell armed around one `WebviewWindowBuilder::build` on the UI thread. wry makes the WebView's container
/// window and then waits, pumping messages, for WebView2's environment and controller: the whole cold start happens
/// inside `build`, before Tauri returns the window. A thread hook sees the container being created, draws the shell
/// into it and into its parent from then on, and shows the window as its launch asked.
pub struct Armed {
    hook: HHOOK,
}

/// Arms the boot shell for the app window `wc` about to be built on this thread.
pub fn arm(
    wc: u64,
    user_data: &Path,
    dark: bool,
    mica: bool,
    show: Option<EarlyShow>,
) -> Option<Armed> {
    let geometry = Geometry::parse()?;
    let palette = Palette::parse(dark, mica, &geometry)?;
    let prefs = std::fs::read(user_data.join("prefs.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .unwrap_or(Value::Null);
    let sides = sides_from_prefs(&prefs, &geometry);
    *PENDING.relock() = Some(Pending {
        wc,
        fields: json!({"wcId": wc, "dark": dark, "mica": mica, "sidebar": sides.list}),
        geometry,
        palette,
        sides,
        show,
        armed: Instant::now(),
        shown: false,
    });
    // SAFETY: a CBT hook for this thread only, with a procedure of this module; `Armed` removes it.
    let hook = unsafe {
        SetWindowsHookExW(
            WH_CBT,
            Some(cbt_proc),
            std::ptr::null_mut(),
            GetCurrentThreadId(),
        )
    };
    if hook.is_null() {
        PENDING.relock().take();
        return None;
    }
    Some(Armed { hook })
}

impl Armed {
    /// `build` returned: the hook comes off. Whether the window was shown while it ran (its `first_show` has then been
    /// done natively, and the caller does it again through Tauri so Tauri's own state agrees).
    pub fn finish(self) -> bool {
        let shown = PENDING.relock().take().is_some_and(|pending| pending.shown);
        drop(self);
        shown
    }
}

impl Drop for Armed {
    fn drop(&mut self) {
        // SAFETY: the hook `arm` set on this thread.
        unsafe { UnhookWindowsHookEx(self.hook) };
        // A build that failed before making its container leaves nothing armed for the next window.
        PENDING.relock().take();
    }
}

fn is_container(hwnd: HWND) -> bool {
    let mut name = [0u16; 32];
    // SAFETY: the class name of a window this thread is creating, into a buffer of the length passed.
    let len = unsafe { GetClassNameW(hwnd, name.as_mut_ptr(), name.len() as i32) };
    String::from_utf16_lossy(&name[..len.max(0) as usize]) == "WRY_WEBVIEW"
}

unsafe extern "system" fn cbt_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HCBT_CREATEWND as i32 {
        let hwnd = wparam as HWND;
        // SAFETY: for HCBT_CREATEWND lparam points to the CBT_CREATEWNDW of the window being created.
        let parent = unsafe { (*(*(lparam as *const CBT_CREATEWNDW)).lpcs).hwndParent };
        if !parent.is_null() && is_container(hwnd) {
            // A panic must not unwind out of a hook procedure.
            let _ = std::panic::catch_unwind(|| container_created(hwnd, parent));
        }
    }
    // SAFETY: the next hook in the chain, with what this one was given.
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
}

/// Retires the native boot-shell renderer for `wc` once the real page has painted.
/// Subsequent `WM_PAINT` messages on `WRY_WEBVIEW` during window resize then take the
/// lightweight solid-fill / validate path instead of allocating a full-window 32-bit DIB.
pub fn page_painted(wc: u64) {
    for painting in PAINTINGS.relock().iter_mut() {
        if painting.wc == wc {
            painting.retired = true;
        }
    }
}

/// wry's container for the window being built exists: from here until WebView2 covers it, it paints the shell. The
/// parent shows now, drawn with the shell before the container is visible over it, so a cold start that holds the
/// thread before its first message pump still has the shell on screen.
fn container_created(container: HWND, parent: HWND) {
    let (wc, mut fields, geometry, palette, sides, show, armed) = {
        let mut pending = PENDING.relock();
        let Some(pending) = pending.as_mut() else {
            return;
        };
        pending.shown |= pending.show.is_some();
        let taken = (
            pending.wc,
            pending.fields.clone(),
            pending.geometry.clone(),
            pending.palette,
            pending.sides,
            pending.show,
            pending.armed,
        );
        // One container per build: a second WebView made inside it is not this window's.
        pending.show = None;
        taken
    };
    // SAFETY: GWLP_WNDPROC of a window this thread is creating takes a window procedure and returns the one it
    // replaces.
    let previous = unsafe {
        SetWindowLongPtrW(
            container,
            GWLP_WNDPROC,
            container_proc as *const () as usize as isize,
        )
    };
    if previous != 0 {
        // SAFETY: the value GWLP_WNDPROC held is the address of a window procedure, a WNDPROC.
        let previous = unsafe {
            std::mem::transmute::<*const (), WNDPROC>(std::ptr::with_exposed_provenance(
                previous as usize,
            ))
        };
        PAINTINGS.relock().push(Painting {
            wc,
            hwnd: container as isize,
            previous,
            geometry: geometry.clone(),
            palette,
            sides,
            painted: false,
            retired: false,
        });
    }
    if let Some(show) = show {
        let command = match show {
            EarlyShow::Show { maximize: true } => SW_SHOWMAXIMIZED,
            EarlyShow::Show { maximize: false } => SW_SHOW,
            EarlyShow::Inactive => SW_SHOWNOACTIVATE,
        };
        // SAFETY: the window this thread is building, complete before its children are created; its client DC is
        // released below, and the container is not visible yet, so nothing clips the drawing.
        unsafe {
            ShowWindow(parent, command);
            let dc = GetDC(parent);
            if !dc.is_null() {
                render(parent, dc, &geometry, &palette, sides);
                ReleaseDC(parent, dc);
            }
        }
    }
    fields["hwnd"] = json!(parent as isize);
    // SAFETY: the DPI of a window of this thread.
    fields["scale"] = json!(f64::from(unsafe { GetDpiForWindow(parent) }.max(96)) / 96.0);
    fields["shown"] = json!(show.map(|show| format!("{show:?}")));
    fields["ms"] = json!(armed.elapsed().as_millis());
    log::log("window.boot_shell", fields);
}

enum PaintPlan {
    Retired(Palette),
    Active(Box<(Geometry, Palette, Sides)>),
}

unsafe extern "system" fn container_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        // Everything is painted in WM_PAINT, background included, so nothing flashes between erase and paint.
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let paint_plan = PAINTINGS
                .relock()
                .iter()
                .find(|painting| painting.hwnd == hwnd as isize)
                .map(|painting| {
                    if painting.retired {
                        PaintPlan::Retired(painting.palette)
                    } else {
                        PaintPlan::Active(Box::new((
                            painting.geometry.clone(),
                            painting.palette,
                            painting.sides,
                        )))
                    }
                });
            let Some(plan) = paint_plan else {
                // SAFETY: the default procedure for a message this thread is dispatching to a window it owns.
                return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) };
            };
            // A panic must not unwind out of a window procedure.
            let _ = std::panic::catch_unwind(|| {
                // SAFETY: the BeginPaint/EndPaint pair of a window of this thread inside its WM_PAINT.
                unsafe {
                    let mut ps: PAINTSTRUCT = std::mem::zeroed();
                    let dc = BeginPaint(hwnd, &mut ps);
                    if !dc.is_null() {
                        match &plan {
                            PaintPlan::Retired(palette) => {
                                // Retired after the real page painted: only fill the exposed dirty strip
                                // for opaque windows; Mica windows keep the transparent DWM backdrop.
                                if palette.sidebar_alpha == 255 {
                                    let brush = CreateSolidBrush(palette.of(Fill::Background));
                                    FillRect(dc, &ps.rcPaint, brush);
                                    DeleteObject(brush as HGDIOBJ);
                                }
                            }
                            PaintPlan::Active(active) => {
                                let (geometry, palette, sides) = &**active;
                                render(hwnd, dc, geometry, palette, *sides);
                            }
                        }
                    }
                    EndPaint(hwnd, &ps);
                }
            });
            if matches!(plan, PaintPlan::Active(_)) {
                let first = PAINTINGS
                    .relock()
                    .iter_mut()
                    .find(|painting| painting.hwnd == hwnd as isize)
                    .is_some_and(|painting| !std::mem::replace(&mut painting.painted, true));
                if first {
                    log::log("window.boot_shell_painted", json!({}));
                    #[cfg(feature = "test-automation")]
                    hold_as_a_cold_start();
                }
            }
            0
        }
        WM_NCDESTROY => {
            let previous = {
                let mut paintings = PAINTINGS.relock();
                let prev = paintings
                    .iter()
                    .find(|painting| painting.hwnd == hwnd as isize)
                    .map(|painting| painting.previous);
                paintings.retain(|painting| painting.hwnd != hwnd as isize);
                prev
            };
            // SAFETY: the procedure this one replaced, with the message it was given.
            match previous {
                Some(previous) => unsafe {
                    CallWindowProcW(previous, hwnd, message, wparam, lparam)
                },
                None => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
            }
        }
        _ => {
            // Fast path: read only the previous WNDPROC without cloning Geometry on every message.
            let previous = PAINTINGS
                .relock()
                .iter()
                .find(|painting| painting.hwnd == hwnd as isize)
                .map(|painting| painting.previous);
            // SAFETY: as for WM_NCDESTROY.
            match previous {
                Some(previous) => unsafe {
                    CallWindowProcW(previous, hwnd, message, wparam, lparam)
                },
                None => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
            }
        }
    }
}

/// Test seam (`MOMO_TEST_SHELL_HOLD_WEBVIEW_MS=<ms>`, test builds only): after the container's first paint the build
/// keeps pumping this thread's messages that long, as wry does while a cold WebView2 environment starts.
#[cfg(feature = "test-automation")]
fn hold_as_a_cold_start() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, MSG, MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW, PostQuitMessage,
        QS_ALLINPUT, TranslateMessage, WM_QUIT,
    };
    let Some(ms) = std::env::var("MOMO_TEST_SHELL_HOLD_WEBVIEW_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
    else {
        return;
    };
    let deadline = Instant::now() + std::time::Duration::from_millis(ms);
    log::log("window.boot_shell_hold", json!({"ms": ms}));
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        // SAFETY: this thread's own message queue, pumped as wry's `wait_with_pump` does.
        unsafe {
            MsgWaitForMultipleObjects(0, std::ptr::null(), 0, left.as_millis() as u32, QS_ALLINPUT);
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                if msg.message == WM_QUIT {
                    PostQuitMessage(msg.wParam as i32);
                    return;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

/// Draws the shell over `hwnd`'s whole client area into `dc`: off screen first, then in one blit, so a resize never
/// shows a half-drawn frame.
///
/// The device-pixel columns of each row (from `top_row` down) the Mica tint makes translucent: the band's (the first
/// `Surface`), less the columns its borders take, so the rail's and the list's `border-r` stay opaque as the page draws
/// them over the tint. None where the scene has no band.
fn translucent_columns(scene: &Scene, scale: f64) -> Option<(Vec<std::ops::Range<usize>>, usize)> {
    let px = |v: f64| (v * scale).round().max(0.0) as usize;
    let band = scene
        .shapes
        .iter()
        .find(|shape| shape.fill == Fill::Surface)?;
    let (start, end) = (px(band.x), px(band.x + band.w));
    let mut cuts: Vec<(usize, usize)> = scene
        .shapes
        .iter()
        .filter(|shape| {
            shape.fill == Fill::Border
                && shape.y >= band.y
                && shape.x >= band.x
                && shape.x < band.x + band.w
        })
        .map(|shape| (px(shape.x), px(shape.x + shape.w)))
        .collect();
    cuts.sort_unstable();
    let mut spans = Vec::new();
    let mut from = start;
    for (cut_start, cut_end) in cuts {
        if cut_start > from {
            spans.push(from..cut_start.min(end));
        }
        from = from.max(cut_end);
    }
    if from < end {
        spans.push(from..end);
    }
    Some((spans, px(band.y)))
}

/// # Safety
/// `dc` is a live device context of `hwnd`, a window of this thread.
unsafe fn render(hwnd: HWND, dc: HDC, geometry: &Geometry, palette: &Palette, sides: Sides) {
    // SAFETY: per the caller; every GDI object made here is selected out and deleted before returning, and the DIB's
    // pixels are read only while it lives, after GdiFlush.
    unsafe {
        let mut client: RECT = std::mem::zeroed();
        GetClientRect(hwnd, &mut client);
        let (w, h) = (client.right - client.left, client.bottom - client.top);
        if w <= 0 || h <= 0 {
            return;
        }
        let scale = f64::from(GetDpiForWindow(hwnd).max(96)) / 96.0;
        let scene = layout(geometry, f64::from(w) / scale, f64::from(h) / scale, sides);
        // A 32-bit DIB, so every pixel carries its alpha: a Mica window composes the client area by it, and GDI
        // alone leaves it 0 (transparent).
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..std::mem::zeroed()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let memory = CreateCompatibleDC(dc);
        let bitmap = CreateDIBSection(
            memory,
            &info,
            DIB_RGB_COLORS,
            &mut bits,
            std::ptr::null_mut(),
            0,
        );
        if bitmap.is_null() || bits.is_null() {
            DeleteDC(memory);
            return;
        }
        let old_bitmap = SelectObject(memory, bitmap as HGDIOBJ);
        for shape in &scene.shapes {
            draw(memory, shape, palette, scale);
        }
        if let Some(points) = &scene.mark {
            draw_polygon(memory, points, palette.mark, scale);
        }
        GdiFlush();
        let pixels = std::slice::from_raw_parts_mut(bits.cast::<u32>(), (w * h) as usize);
        let stride = w as usize;
        // Opaque everywhere but the band's surface under the Mica tint: its columns' borders stay opaque, as the page
        // draws each `border-r` over the tinted background.
        let tint = if palette.sidebar_alpha == 255 {
            None
        } else {
            translucent_columns(&scene, scale)
        };
        for (y, row) in pixels.chunks_exact_mut(stride).enumerate() {
            for pixel in row.iter_mut() {
                *pixel |= 0xff00_0000;
            }
            if let Some((spans, top_row)) = &tint {
                if y < *top_row {
                    continue;
                }
                for span in spans {
                    let (start, end) = (span.start.min(stride), span.end.min(stride));
                    for pixel in &mut row[start..end] {
                        *pixel = premultiplied(*pixel, palette.sidebar_alpha);
                    }
                }
            }
        }
        BitBlt(dc, 0, 0, w, h, memory, 0, 0, SRCCOPY);
        SelectObject(memory, old_bitmap);
        DeleteObject(bitmap as HGDIOBJ);
        DeleteDC(memory);
    }
}

/// A DIB pixel (`0x00RRGGBB`) with alpha `a`, its colour premultiplied as DWM composes it.
fn premultiplied(pixel: u32, a: u8) -> u32 {
    let a = u32::from(a);
    let channel = |shift: u32| (((pixel >> shift) & 0xff) * a / 255) << shift;
    (a << 24) | channel(16) | channel(8) | channel(0)
}

/// # Safety
/// `dc` is a live device context of this thread.
unsafe fn draw(dc: HDC, shape: &Shape, palette: &Palette, scale: f64) {
    let px = |v: f64| (v * scale).round() as i32;
    let (left, top) = (px(shape.x), px(shape.y));
    let (right, bottom) = (px(shape.x + shape.w), px(shape.y + shape.h));
    // SAFETY: per the caller; the brush and pen are selected out and deleted before returning.
    unsafe {
        let brush = CreateSolidBrush(palette.of(shape.fill));
        if shape.radius <= 0.0 && shape.outline.is_none() {
            FillRect(
                dc,
                &RECT {
                    left,
                    top,
                    right,
                    bottom,
                },
                brush,
            );
        } else {
            let line = shape.outline.unwrap_or(shape.fill);
            let pen = CreatePen(PS_SOLID, px(1.0).max(1), palette.of(line));
            let old_pen = SelectObject(dc, pen as HGDIOBJ);
            let old_brush = SelectObject(dc, brush as HGDIOBJ);
            let corner = px(2.0 * shape.radius);
            RoundRect(dc, left, top, right, bottom, corner, corner);
            SelectObject(dc, old_brush);
            SelectObject(dc, old_pen);
            DeleteObject(pen as HGDIOBJ);
        }
        DeleteObject(brush as HGDIOBJ);
    }
}

/// # Safety
/// `dc` is a live device context of this thread.
unsafe fn draw_polygon(dc: HDC, points: &[(f64, f64)], colour: u32, scale: f64) {
    let Ok(count) = i32::try_from(points.len()) else {
        return;
    };
    if count < 3 {
        return;
    }
    let vertices: Vec<POINT> = points
        .iter()
        .map(|&(x, y)| POINT {
            x: (x * scale).round() as i32,
            y: (y * scale).round() as i32,
        })
        .collect();
    // SAFETY: per the caller; `vertices` stays live across `Polygon` and every GDI object is selected out and deleted.
    unsafe {
        let brush = CreateSolidBrush(colour);
        let pen = CreatePen(PS_SOLID, 1, colour);
        let old_pen = SelectObject(dc, pen as HGDIOBJ);
        let old_brush = SelectObject(dc, brush as HGDIOBJ);
        Polygon(dc, vertices.as_ptr(), count);
        SelectObject(dc, old_brush);
        SelectObject(dc, old_pen);
        DeleteObject(pen as HGDIOBJ);
        DeleteObject(brush as HGDIOBJ);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn geometry() -> Geometry {
        Geometry::parse().expect("boot-shell-geometry.json")
    }

    /// The list as given, the panel as a first run has it.
    fn sides(list: Option<f64>) -> Sides {
        Sides {
            list,
            panel: 280.0,
            panel_left: false,
        }
    }

    fn find(shapes: &[Shape], fill: Fill) -> Vec<Shape> {
        shapes
            .iter()
            .copied()
            .filter(|shape| shape.fill == fill)
            .collect()
    }

    #[test]
    fn the_sidebar_is_drawn_as_the_prefs_left_it() {
        let g = geometry();
        assert_eq!(
            sides_from_prefs(&json!({"sidebarWidth": 320}), &g),
            sides(Some(320.0))
        );
        assert_eq!(
            sides_from_prefs(&Value::Null, &g),
            sides(Some(g.sidebar_width.default))
        );
        assert_eq!(
            sides_from_prefs(&json!({"sidebarWidth": 320, "sidebarVisible": false}), &g),
            sides(None)
        );
        let scene = layout(&g, 1400.0, 900.0, sides(Some(9999.0)));
        // The rail and the list share one band: the rail's 40 DIP, then the list at its widest.
        assert_eq!(g.rail_px, 40.0);
        assert_eq!(
            find(&scene.shapes, Fill::Surface)[0].w,
            g.rail_px + g.sidebar_width.max
        );
        assert_eq!(find(&scene.shapes, Fill::Surface)[0].y, 36.0);
        let lines = find(&scene.shapes, Fill::Border);
        assert_eq!((lines[0].x, lines[0].w, lines[0].y), (0.0, 1400.0, 35.0));
        assert_eq!((lines[1].x, lines[1].y), (g.rail_px - 1.0, 36.0));
        assert_eq!(
            (lines[2].x, lines[2].y),
            (g.rail_px + g.sidebar_width.max - 1.0, 36.0)
        );
        assert_eq!(find(&scene.shapes, Fill::TitleBar)[0].w, 1400.0);
        // window-before-paint.e2e.ts's window (1400 DIP, the list's 320): the main pane starts past the rail, at 360,
        // the list's border its last pixel before it.
        let e2e = layout(&g, 1400.0, 900.0, sides(Some(320.0)));
        assert_eq!(find(&e2e.shapes, Fill::Surface)[0].w, g.rail_px + 320.0);
        assert_eq!(
            find(&e2e.shapes, Fill::Border)[2].x,
            g.rail_px + 320.0 - 1.0
        );
        // An 800 DIP window with a saved 500: the list leaves the session its 320 beside the rail, as the page does.
        let fitted = layout(&g, 800.0, 900.0, sides(Some(500.0)));
        assert_eq!(g.session_min_px, 320.0);
        assert_eq!(
            find(&fitted.shapes, Fill::Surface)[0].w,
            800.0 - g.session_min_px
        );
        // Narrower than rail, list minimum and session: the list keeps its minimum.
        let floor = layout(&g, 500.0, 900.0, sides(Some(500.0)));
        assert_eq!(
            find(&floor.shapes, Fill::Surface)[0].w,
            g.rail_px + g.sidebar_width.min
        );
        // A list left collapsed keeps the rail.
        let collapsed = layout(&g, 1400.0, 900.0, sides(None));
        assert_eq!(find(&collapsed.shapes, Fill::Surface)[0].w, g.rail_px);
        assert_eq!(find(&collapsed.shapes, Fill::Border).len(), 3);
    }

    #[test]
    fn the_side_panel_stands_where_the_page_opens_with_it() {
        let g = geometry();
        assert_eq!(
            sides_from_prefs(&json!({"gui.panelWidth": 304, "panelSide": "left"}), &g),
            Sides {
                list: Some(g.sidebar_width.default),
                panel: 304.0,
                panel_left: true,
            }
        );
        let columns = |width: f64, sides: Sides| -> Vec<(f64, f64)> {
            find(&layout(&g, width, 900.0, sides).shapes, Fill::Surface)
                .iter()
                .map(|shape| (shape.x, shape.w))
                .collect()
        };
        // The first run in the default 1400 DIP window, and the same with the panel on the left.
        let first = sides(Some(280.0));
        assert_eq!(columns(1400.0, first), [(0.0, 320.0), (1120.0, 280.0)]);
        let left = Sides {
            panel_left: true,
            ..first
        };
        assert_eq!(columns(1400.0, left), [(0.0, 320.0), (320.0, 280.0)]);
        // At the narrowest window that opens with it, the panel gives way to a wide list and the session's 320.
        let wide = Sides {
            list: Some(500.0),
            panel: 840.0,
            panel_left: false,
        };
        assert_eq!(
            columns(g.panel_open_min_px, wide),
            [(0.0, 540.0), (860.0, 340.0)]
        );
        assert_eq!(columns(g.panel_open_min_px - 1.0, wide), [(0.0, 540.0)]);
        // The composer keeps to the sessions between the two.
        let composer = find(&layout(&g, 1400.0, 900.0, left).shapes, Fill::Field)[0];
        assert!(composer.x > 600.0 && composer.x + composer.w < 1400.0);
    }

    #[test]
    fn the_mica_tint_leaves_each_columns_border_opaque() {
        let g = geometry();
        // window-before-paint.e2e.ts's window: the rail's border (x 39) and the list's (x 359) stay opaque, the
        // surfaces either side of them take the tint, the title bar above the band none of it.
        let scene = layout(&g, 1400.0, 900.0, sides(Some(320.0)));
        assert_eq!(
            translucent_columns(&scene, 1.0),
            Some((vec![0..39, 40..359], 36))
        );
        // At 150 % the border columns are as GDI fills them: 39 DIP is 58.5 → 59, 40 is 60.
        assert_eq!(
            translucent_columns(&scene, 1.5),
            Some((vec![0..59, 60..539], 54))
        );
        // A list left collapsed: the rail alone, its border opaque.
        let collapsed = layout(&g, 1400.0, 900.0, sides(None));
        let rail_only: Vec<std::ops::Range<usize>> = std::iter::once(0..39).collect();
        assert_eq!(translucent_columns(&collapsed, 1.0), Some((rail_only, 36)));
    }

    #[test]
    fn the_composer_sits_in_the_reading_column_above_the_bottom_pad() {
        let g = geometry();
        let scene = layout(&g, 1400.0, 900.0, sides(Some(280.0)));
        let composer = find(&scene.shapes, Fill::Field)[0];
        // An 800-wide pane between the list and the panel: its pad is 3 % of it, and the column is narrower.
        assert_eq!(composer.w, g.column_reading_px);
        let region = 800.0 - g.scrollbar_px;
        assert_eq!(composer.x, 320.0 + (region - g.column_reading_px) / 2.0);
        assert_eq!(composer.y + composer.h, 900.0 - g.composer_bottom_px);
        assert_eq!(composer.outline, Some(Fill::Border));
        // A narrow pane: the box fills the region inside the minimum pad.
        let narrow = find(&layout(&g, 540.0, 600.0, sides(None)).shapes, Fill::Field)[0];
        assert_eq!(narrow.w, 500.0 - g.scrollbar_px - 2.0 * g.column_pad_px.min);
    }

    #[test]
    fn the_mark_is_centred_between_the_top_bar_and_the_composer() {
        let g = geometry();
        let scene = layout(&g, 1400.0, 900.0, sides(Some(280.0)));
        let points = scene.mark.expect("Peach-Orb polygon");
        assert!(points.len() >= 12);
        let min_x = points.iter().map(|&(x, _)| x).fold(f64::INFINITY, f64::min);
        let max_x = points
            .iter()
            .map(|&(x, _)| x)
            .fold(f64::NEG_INFINITY, f64::max);
        let min_y = points.iter().map(|&(_, y)| y).fold(f64::INFINITY, f64::min);
        let max_y = points
            .iter()
            .map(|&(_, y)| y)
            .fold(f64::NEG_INFINITY, f64::max);
        let centre_x = 320.0 + 800.0 / 2.0;
        assert!(((min_x + max_x) / 2.0 - centre_x).abs() < 1e-9);
        let composer = find(&scene.shapes, Fill::Field)[0];
        let centre_y = (g.topbar_px + composer.y - g.composer_gap_px) / 2.0;
        assert!(((min_y + max_y) / 2.0 - centre_y).abs() < 1.0);
        assert!(max_x - min_x <= g.mark_px);
        assert!(max_y - min_y <= g.mark_px);
        // No room between the bars: no mark.
        assert!(layout(&g, 1400.0, 150.0, sides(None)).mark.is_none());
    }

    #[test]
    fn both_schemes_have_every_colour_and_mica_tints_only_the_sidebar() {
        let g = geometry();
        let expected_mark = colorref(&g.mark.color).unwrap();
        for dark in [false, true] {
            let opaque = Palette::parse(dark, false, &g).unwrap();
            assert_eq!(opaque.sidebar_alpha, 255);
            assert_eq!(opaque.mark, expected_mark);
            assert_eq!(Palette::parse(dark, true, &g).unwrap().sidebar_alpha, 158);
        }
        assert_eq!(colorref("#123456"), Some(0x0056_3412));
        assert_eq!(premultiplied(0x00ff_8000, 255), 0xffff_8000);
        assert_eq!(premultiplied(0x00ff_8000, 158), 0x9e9e_4f00);
    }

    #[test]
    fn page_painted_retires_only_matching_window_container() {
        let g = geometry();
        let palette = Palette::parse(true, false, &g).expect("palette");
        let base_len = {
            let mut paintings = PAINTINGS.relock();
            let len = paintings.len();
            paintings.push(Painting {
                wc: 90_001,
                hwnd: 90_001,
                previous: None,
                geometry: g.clone(),
                palette,
                sides: sides(None),
                painted: true,
                retired: false,
            });
            paintings.push(Painting {
                wc: 90_002,
                hwnd: 90_002,
                previous: None,
                geometry: g,
                palette,
                sides: sides(None),
                painted: true,
                retired: false,
            });
            len
        };
        page_painted(90_001);
        {
            let mut paintings = PAINTINGS.relock();
            let p1 = paintings.iter().find(|p| p.wc == 90_001).expect("wc 90001");
            let p2 = paintings.iter().find(|p| p.wc == 90_002).expect("wc 90002");
            assert!(p1.retired);
            assert!(!p2.retired);
            paintings.retain(|p| p.wc != 90_001 && p.wc != 90_002);
            assert_eq!(paintings.len(), base_len);
        }
    }
}
