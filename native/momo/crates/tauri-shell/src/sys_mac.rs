//! The macOS counterparts of `sys`: AppKit and process calls only this shell makes. What `shell_core`'s own modules
//! and its tests need stays in `shell_core::sys_mac`. `unsafe_code` is allowed here; each block carries its
//! `// SAFETY:` line.
#![allow(unsafe_code)]

#[path = "sys_mac/app.rs"]
pub mod app;
#[path = "sys_mac/childproc.rs"]
pub mod childproc;
#[path = "sys_mac/clipboard.rs"]
pub mod clipboard;
#[path = "sys_mac/dialogs.rs"]
pub mod dialogs;
#[path = "sys_mac/menu.rs"]
pub mod menu;
#[path = "sys_mac/shellops.rs"]
pub mod shellops;
#[path = "sys_mac/thumbnail.rs"]
pub mod thumbnail;
#[path = "sys_mac/video_frames.rs"]
pub mod video_frames;
#[path = "sys_mac/window.rs"]
pub mod window;

use std::ffi::c_void;

unsafe extern "C" {
    static _dispatch_main_q: u8;
    fn dispatch_async_f(
        queue: *const c_void,
        context: *mut c_void,
        work: unsafe extern "C" fn(*mut c_void),
    );
}

/// AppKit menu tracking pumps events. Queuing a Tauri task still enters tao's
/// callback, so defer directly to GCD and resolve window handles on that turn.
pub fn on_main(work: impl FnOnce() + Send + 'static) {
    // SAFETY: this closure can move to the main thread from any caller.
    unsafe { enqueue(work) }
}

pub(crate) fn dispatch_main_async<F: FnOnce() + 'static>(_mtm: objc2::MainThreadMarker, work: F) {
    // SAFETY: both caller and callback are on the main thread, even for !Send captures.
    unsafe { enqueue(work) }
}

/// # Safety
/// The closure must be safe to invoke and drop on the main thread.
unsafe fn enqueue<F: FnOnce() + 'static>(work: F) {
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
