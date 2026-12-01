//! WKWebView reports the blank DOM target after AppKit dispatched mouseDown. Keep the actual
//! mouse event until the gesture ends; never invent one or drag a different window.
//!
//! `act` runs inside Tauri's `with_webview` (`Event::UserEvent` -> tao's `Handler::handle_user_events`),
//! which holds tao's non-reentrant `HANDLER.callback` and `HANDLER.control_flow` mutexes on the main
//! thread. Invoking AppKit window actions (`performZoom:`, `_zoomFill:`, `performMiniaturize:`,
//! `performWindowDragWithEvent:`) synchronously there causes AppKit to call `-[TaoView drawRect:]` ->
//! `AppState::handle_redraw()` -> `HANDLER.callback.lock()` on the same thread, deadlocking the UI.
//! Dispatching the validated action asynchronously onto libdispatch's main queue runs it on the next
//! runloop turn after tao has released its callback locks.
#![allow(unsafe_code)]

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DoubleClickAction {
    Zoom,
    Fill,
    Miniaturize,
    None,
}

/// Maps macOS `AppleActionOnDoubleClick` preference to the native window action.
/// Unset or `"Maximize"` zooms; `"Fill"` uses `_zoomFill:` on macOS 15+ and falls back to zoom;
/// `"Minimize"` miniaturizes; `"None"` or unknown values do nothing.
pub(crate) fn resolve_double_click_action(
    preference: Option<&str>,
    supports_zoom_fill: bool,
) -> DoubleClickAction {
    match preference {
        None | Some("Maximize") => DoubleClickAction::Zoom,
        Some("Minimize") => DoubleClickAction::Miniaturize,
        Some("Fill") if supports_zoom_fill => DoubleClickAction::Fill,
        Some("Fill") => DoubleClickAction::Zoom,
        Some(_) => DoubleClickAction::None,
    }
}

/// Checks whether a deferred `performWindowDragWithEvent:` is still valid when its main-queue turn
/// runs: no later mouse event (e.g. click-1 release or click-2 press) may have arrived, the window
/// must still be visible, and the primary mouse button must still be pressed.
pub(crate) fn should_begin_deferred_drag(
    captured_seq: u64,
    current_seq: u64,
    window_visible: bool,
    primary_button_down: bool,
) -> bool {
    captured_seq == current_seq && window_visible && primary_button_down
}

#[cfg(target_os = "macos")]
mod macos {
    use super::{DoubleClickAction, resolve_double_click_action, should_begin_deferred_drag};
    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, NSObjectProtocol};
    use objc2::{MainThreadMarker, msg_send, sel};
    use objc2_app_kit::{NSEvent, NSEventMask, NSEventType, NSWindow};
    use objc2_foundation::{NSUserDefaults, ns_string};
    use objc2_web_kit::WKWebView;
    use std::cell::{Cell, OnceCell, RefCell};
    use std::ffi::c_void;
    use std::ptr::NonNull;

    unsafe extern "C" {
        static _dispatch_main_q: u8;
        fn dispatch_async_f(
            queue: *const c_void,
            context: *mut c_void,
            work: unsafe extern "C" fn(*mut c_void),
        );
    }

    fn dispatch_main_async<F: FnOnce() + 'static>(_mtm: MainThreadMarker, work: F) {
        unsafe extern "C" fn trampoline<F: FnOnce() + 'static>(ctx: *mut c_void) {
            // SAFETY: `ctx` was allocated by `Box::into_raw` below and runs once on the main thread.
            let work = unsafe { Box::from_raw(ctx.cast::<F>()) };
            // Never unwind across the C ABI boundary into libdispatch.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work));
        }
        let ctx = Box::into_raw(Box::new(work)).cast::<c_void>();
        // SAFETY: `_dispatch_main_q` is libdispatch's process-global main queue; `trampoline::<F>`
        // runs once on the main thread and frees `ctx`.
        unsafe {
            dispatch_async_f(
                (&raw const _dispatch_main_q).cast::<c_void>(),
                ctx,
                trampoline::<F>,
            );
        }
    }

    thread_local! {
        static MONITOR: OnceCell<Retained<AnyObject>> = const { OnceCell::new() };
        static MOUSE: RefCell<Option<(u64, Retained<NSEvent>)>> = const { RefCell::new(None) };
        static MOUSE_SEQ: Cell<u64> = const { Cell::new(0) };
    }

    pub(in crate::mac_drag) fn install() -> Result<(), &'static str> {
        MainThreadMarker::new().ok_or("title bar input needs the AppKit main thread")?;
        MONITOR.with(|slot| {
            if slot.get().is_some() {
                return Ok(());
            }
            let capture = RcBlock::new(|ptr: NonNull<NSEvent>| {
                let seq = MOUSE_SEQ.with(|cell| {
                    let next = cell.get().wrapping_add(1);
                    cell.set(next);
                    next
                });
                // SAFETY: AppKit passes a live event here. Return the original untouched.
                let event = unsafe { ptr.as_ref() };
                let remember =
                    event.r#type() == NSEventType::LeftMouseDown || event.clickCount() == 2;
                MOUSE.replace(if remember {
                    // SAFETY: `ptr` is a live `NSEvent` passed to the local event monitor.
                    unsafe { Retained::retain(ptr.as_ptr()) }.map(|retained| (seq, retained))
                } else {
                    None
                });
                ptr.as_ptr()
            });
            // Local to this application. No global monitor, event posting or input permission.
            let monitor = unsafe {
                NSEvent::addLocalMonitorForEventsMatchingMask_handler(
                    NSEventMask::LeftMouseDown | NSEventMask::LeftMouseUp,
                    &capture,
                )
            }
            .ok_or("could not watch app title bar input")?;
            slot.set(monitor)
                .map_err(|_| "title bar input already installed")
        })
    }

    pub(in crate::mac_drag) fn act(
        view: &tauri::webview::PlatformWebview,
        drag: bool,
        x: f64,
        y: f64,
    ) -> Result<(), &'static str> {
        let mtm = MainThreadMarker::new().ok_or("title bar input needs the AppKit main thread")?;
        // SAFETY: with_webview passes the caller's live NSWindow on the main thread.
        let window = unsafe { Retained::retain(view.ns_window().cast::<NSWindow>()) }
            .ok_or("app window closed")?;
        let captured = MOUSE.with_borrow_mut(|mouse| {
            let (_, event) = mouse.as_ref()?;
            let kind = if drag {
                NSEventType::LeftMouseDown
            } else {
                NSEventType::LeftMouseUp
            };
            (event.windowNumber() == window.windowNumber()
                && event.r#type() == kind
                && event.clickCount() == if drag { 1 } else { 2 })
            .then(|| mouse.take().unwrap())
        });
        let Some((captured_seq, event)) = captured else {
            return Ok(());
        }; // The user released the mouse before the IPC arrived.
        // A delayed call cannot borrow a later mouse-down elsewhere in this window.
        // SAFETY: WKWebView and its page zoom are supplied by the live main-thread view.
        let web =
            unsafe { view.inner().cast::<WKWebView>().as_ref() }.ok_or("app webview closed")?;
        let point = web.convertPoint_fromView(event.locationInWindow(), None);
        let zoom = unsafe { web.pageZoom() };
        let css_y = if web.isFlipped() {
            point.y
        } else {
            web.bounds().size.height - point.y
        } / zoom;
        if !(0.0..36.0).contains(&css_y)
            || (css_y - y).abs() > 1.0
            || (point.x / zoom - x).abs() > 1.0
        {
            return Ok(());
        }
        if drag {
            dispatch_main_async(mtm, move || {
                let current_seq = MOUSE_SEQ.with(Cell::get);
                let primary_down = NSEvent::pressedMouseButtons() & 1 != 0;
                if should_begin_deferred_drag(
                    captured_seq,
                    current_seq,
                    window.isVisible(),
                    primary_down,
                ) {
                    window.performWindowDragWithEvent(&event);
                }
            });
        } else {
            let setting = NSUserDefaults::standardUserDefaults()
                .stringForKey(ns_string!("AppleActionOnDoubleClick"));
            let pref = match setting.as_deref() {
                None => None,
                Some(s) if s == ns_string!("Maximize") => Some("Maximize"),
                Some(s) if s == ns_string!("Minimize") => Some("Minimize"),
                Some(s) if s == ns_string!("Fill") => Some("Fill"),
                Some(s) if s == ns_string!("None") => Some("None"),
                Some(_) => Some("Other"),
            };
            let action =
                resolve_double_click_action(pref, window.respondsToSelector(sel!(_zoomFill:)));
            if action != DoubleClickAction::None {
                dispatch_main_async(mtm, move || {
                    if !window.isVisible() {
                        return;
                    }
                    match action {
                        DoubleClickAction::Zoom => window.performZoom(None),
                        DoubleClickAction::Miniaturize => window.performMiniaturize(None),
                        DoubleClickAction::Fill => {
                            // AppKit's Fill action maintains its own restore frame (macOS 15+).
                            // SAFETY: `respondsToSelector(_zoomFill:)` was checked on this window.
                            unsafe {
                                let _: () =
                                    msg_send![&*window, _zoomFill: Option::<&AnyObject>::None];
                            }
                        }
                        DoubleClickAction::None => {}
                    }
                });
            }
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
pub(super) fn install() -> Result<(), &'static str> {
    macos::install()
}

#[cfg(target_os = "macos")]
pub(super) fn act(
    view: &tauri::webview::PlatformWebview,
    drag: bool,
    x: f64,
    y: f64,
) -> Result<(), &'static str> {
    macos::act(view, drag, x, y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_macos_double_click_preferences_with_fill_fallback() {
        assert_eq!(
            resolve_double_click_action(None, true),
            DoubleClickAction::Zoom
        );
        assert_eq!(
            resolve_double_click_action(Some("Maximize"), true),
            DoubleClickAction::Zoom
        );
        assert_eq!(
            resolve_double_click_action(Some("Minimize"), true),
            DoubleClickAction::Miniaturize
        );
        assert_eq!(
            resolve_double_click_action(Some("Fill"), true),
            DoubleClickAction::Fill
        );
        assert_eq!(
            resolve_double_click_action(Some("Fill"), false),
            DoubleClickAction::Zoom
        );
        assert_eq!(
            resolve_double_click_action(Some("None"), true),
            DoubleClickAction::None
        );
        assert_eq!(
            resolve_double_click_action(Some("Unknown"), true),
            DoubleClickAction::None
        );
    }

    #[test]
    fn deferred_drag_cancels_when_mouse_sequence_advances_or_button_released() {
        assert!(should_begin_deferred_drag(7, 7, true, true));
        // Click-1 released or click-2 started before GCD main-queue turn: never hijack double-click.
        assert!(!should_begin_deferred_drag(7, 8, true, true));
        assert!(!should_begin_deferred_drag(7, 7, true, false));
        // Window closed or hidden before GCD turn.
        assert!(!should_begin_deferred_drag(7, 7, false, true));
    }
}
