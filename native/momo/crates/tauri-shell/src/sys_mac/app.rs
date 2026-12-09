//! The Dock badge (`app_window.rs`' waiting/working mark). AppKit is reached with runtime `msg_send!` calls (no
//! per-class cargo feature, as in `desk`). Main thread.

use std::ptr::null_mut;

use objc2::runtime::AnyObject;
use objc2::{class, msg_send};
use objc2_foundation::NSString;

/// The Dock tile's badge; empty text clears it.
pub fn set_badge(text: &str) {
    // SAFETY: `sharedApplication` answers the process's NSApplication, `dockTile` its NSDockTile; `setBadgeLabel:`
    // takes an NSString or nil.
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let tile: *mut AnyObject = msg_send![app, dockTile];
        if text.is_empty() {
            let _: () = msg_send![tile, setBadgeLabel: null_mut::<AnyObject>()];
        } else {
            let _: () = msg_send![tile, setBadgeLabel: &*NSString::from_str(text)];
        }
    }
}
