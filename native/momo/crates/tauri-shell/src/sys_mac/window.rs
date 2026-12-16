//! The Dock icon's progress bar (`app_window.rs`' run progress, main thread) and where an app window's traffic
//! lights sit.

use objc2::rc::{Allocated, Retained};
use std::cell::RefCell;
use std::ptr::null_mut;

use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, class, msg_send};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use tauri::utils::config::LogicalPosition;

thread_local! {
    // NSDockTile retains its content view, which retains the bar. Keep our own
    // reference only while displaying progress, never a borrowed address.
    static DOCK_PROGRESS: RefCell<Option<Retained<AnyObject>>> = const { RefCell::new(None) };
}

fn dock_indicator<T>(slot: &mut Option<T>, active: bool, create: impl FnOnce() -> T) -> Option<&T> {
    if active {
        Some(slot.get_or_insert_with(create))
    } else {
        *slot = None;
        None
    }
}

/// The title bar row the page draws under the traffic lights: the renderer's `--sc-topbar-h`, in points.
const TITLE_ROW: f64 = 36.0;
/// The close button's left edge, as `MAC.trafficLights` in the renderer's `lib/chrome-layout.ts` expects it.
const TRAFFIC_LIGHTS_X: f64 = 16.0;
/// `NSWindowStyleMaskTitled | Closable | Miniaturizable | Resizable`: a window with all three lights.
const TITLED_WINDOW: usize = 1 | 2 | 4 | 8;

/// The `y` of tao's traffic-light inset that puts the lights' centre on the middle of a `row` points high.
///
/// The inset is not a distance from the window's top. tao (`inset_traffic_lights`) makes the title bar container
/// `button + y` high and leaves each button where AppKit laid it out, `(titlebar - button) / 2` above the
/// container's bottom edge. So a button's top ends `y - (titlebar - button) / 2` below the window's top, and for
/// that to be `(row - button) / 2` the inset is the sum of the two margins. 12 with macOS 27's 32 pt title bar and
/// 14 pt buttons left the lights 3 pt from the top, their centre 8 pt above the row's (#416).
pub fn traffic_light_inset_y(row: f64, titlebar: f64, button: f64) -> f64 {
    ((titlebar - button) / 2.0).max(0.0) + ((row - button) / 2.0).max(0.0)
}

/// What this macOS gives a titled window: its title bar's height and a traffic light's, in points. Both changed
/// between releases (28 and 16 up to macOS 15, 32 and 14 from 26), so they are asked, never assumed.
fn titlebar_metrics() -> (f64, f64) {
    let content = NSRect {
        origin: NSPoint { x: 0.0, y: 0.0 },
        size: NSSize {
            width: 400.0,
            height: 300.0,
        },
    };
    // SAFETY: a class method of NSWindow that only computes a rectangle; it takes and returns plain structs.
    let frame: NSRect = unsafe {
        msg_send![class!(NSWindow), frameRectForContentRect: content, styleMask: TITLED_WINDOW]
    };
    let titlebar = frame.size.height - content.size.height;
    // A button can only be made on the main thread. Off it, the size follows the title bar's generation.
    let mut button = if titlebar >= 32.0 { 14.0 } else { 16.0 };
    if MainThreadMarker::new().is_some() {
        // SAFETY: on the main thread; the class method returns an autoreleased NSButton or nil, and `frame` of a
        // live view returns a plain struct. 0 is NSWindowCloseButton.
        unsafe {
            let close: *mut AnyObject = msg_send![
                class!(NSWindow),
                standardWindowButton: 0usize,
                forStyleMask: TITLED_WINDOW
            ];
            if !close.is_null() {
                let frame: NSRect = msg_send![close, frame];
                if frame.size.height > 0.0 {
                    button = frame.size.height;
                }
            }
        }
    }
    (titlebar, button)
}

/// The traffic-light inset of a new app window: the lights start 16 pt from the left and their centre line is the
/// title row's, on every macOS. tao keeps it across resizes and restores it after fullscreen.
pub fn traffic_light_position() -> LogicalPosition {
    let (titlebar, button) = titlebar_metrics();
    LogicalPosition {
        x: TRAFFIC_LIGHTS_X,
        y: traffic_light_inset_y(TITLE_ROW, titlebar, button),
    }
}

/// `setProgressBar` on the Dock icon, as Electron draws it: the dock tile gets a content view holding the app icon
/// and a bar-style `NSProgressIndicator`. `fraction`: `None` removes the bar, `Some(None)` indeterminate,
/// `Some(Some(f))` determinate 0..=1.
pub fn set_dock_progress(fraction: Option<Option<f64>>) {
    if fraction.is_none() && DOCK_PROGRESS.with_borrow(Option::is_none) {
        return;
    }
    let Some(_main) = MainThreadMarker::new() else {
        return;
    };
    // SAFETY: all AppKit objects are created and used on the main thread.
    // Allocated/Retained balance both +1 init results, even when the tile is cleared.
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let tile: *mut AnyObject = msg_send![app, dockTile];
        if tile.is_null() {
            return;
        }
        let bar = DOCK_PROGRESS.with_borrow_mut(|slot| {
            if let Some(bar) = slot.as_deref()
                && !matches!(fraction, Some(None))
            {
                let _: () = msg_send![bar, stopAnimation: null_mut::<AnyObject>()];
            }
            dock_indicator(slot, fraction.is_some(), || {
                let size: NSSize = msg_send![tile, size];
                let frame = NSRect {
                    origin: NSPoint { x: 0.0, y: 0.0 },
                    size,
                };
                let view: Allocated<AnyObject> = msg_send![class!(NSImageView), alloc];
                let view: Retained<AnyObject> = msg_send![view, initWithFrame: frame];
                let icon: *mut AnyObject = msg_send![app, applicationIconImage];
                let _: () = msg_send![&*view, setImage: icon];
                let bar_frame = NSRect {
                    origin: NSPoint { x: 0.0, y: 0.0 },
                    size: NSSize {
                        width: size.width,
                        height: 15.0,
                    },
                };
                let bar: Allocated<AnyObject> = msg_send![class!(NSProgressIndicator), alloc];
                let bar: Retained<AnyObject> = msg_send![bar, initWithFrame: bar_frame];
                let _: () = msg_send![&*bar, setStyle: 0usize]; // NSProgressIndicatorStyleBar
                let _: () = msg_send![&*bar, setMinValue: 0.0f64];
                let _: () = msg_send![&*bar, setMaxValue: 1.0f64];
                let _: () = msg_send![&*view, addSubview: &*bar];
                let _: () = msg_send![tile, setContentView: &*view];
                bar
            })
            .cloned()
        });
        let (Some(bar), Some(fraction)) = (bar, fraction) else {
            let _: () = msg_send![tile, setContentView: null_mut::<AnyObject>()];
            let _: () = msg_send![tile, display];
            return;
        };
        match fraction {
            None => {
                let _: () = msg_send![&*bar, setIndeterminate: true];
                let _: () = msg_send![&*bar, startAnimation: null_mut::<AnyObject>()];
            }
            Some(f) => {
                let _: () = msg_send![&*bar, setIndeterminate: false];
                let _: () = msg_send![&*bar, setDoubleValue: f.clamp(0.0, 1.0)];
            }
        }
        let _: () = msg_send![tile, display];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dock_retains_only_one_indicator_until_cleared() {
        use std::rc::Rc;
        let mut slot = None;
        let bar = Rc::new(());
        for _ in 0..100 {
            let active = dock_indicator(&mut slot, true, || bar.clone()).unwrap();
            assert!(Rc::ptr_eq(&bar, active));
            assert_eq!(Rc::strong_count(&bar), 2);
            dock_indicator(&mut slot, true, || panic!("recreated the bar"));
            assert!(dock_indicator(&mut slot, false, || unreachable!()).is_none());
            assert_eq!(Rc::strong_count(&bar), 1);
        }
    }

    /// tao leaves a button `(titlebar - button) / 2` above the bottom of a container `button + y` high.
    fn centre_from_top(y: f64, titlebar: f64, button: f64) -> f64 {
        (button + y) - (titlebar - button) / 2.0 - button / 2.0
    }

    #[test]
    fn the_lights_centre_on_the_title_row_on_every_title_bar_generation() {
        // (title bar, button): macOS 26 and later, macOS 11 to 15, and a size no release has yet.
        for (titlebar, button) in [(32.0, 14.0), (28.0, 16.0), (30.0, 15.0)] {
            let y = traffic_light_inset_y(TITLE_ROW, titlebar, button);
            assert_eq!(centre_from_top(y, titlebar, button), TITLE_ROW / 2.0);
        }
        assert_eq!(traffic_light_inset_y(TITLE_ROW, 32.0, 14.0), 20.0);
        assert_eq!(traffic_light_inset_y(TITLE_ROW, 28.0, 16.0), 16.0);
    }

    #[test]
    fn the_old_fixed_inset_left_the_lights_above_the_row() {
        assert_eq!(centre_from_top(12.0, 32.0, 14.0), 10.0);
    }

    #[test]
    fn this_macos_gets_an_inset_that_centres_its_own_lights() {
        let (titlebar, button) = titlebar_metrics();
        let position = traffic_light_position();
        assert_eq!(position.x, TRAFFIC_LIGHTS_X);
        assert_eq!(
            centre_from_top(position.y, titlebar, button),
            TITLE_ROW / 2.0
        );
    }
}
