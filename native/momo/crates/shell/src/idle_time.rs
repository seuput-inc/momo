//! Whole seconds since the last keyboard or mouse input, read by the shell and the core updater.
#[cfg(target_os = "macos")]
pub fn idle_seconds() -> Option<u64> {
    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        fn CGEventSourceSecondsSinceLastEventType(state: i32, event: u32) -> f64;
    }
    // SAFETY: 0 is the combined session, all bits set denotes every input event.
    let seconds = unsafe { CGEventSourceSecondsSinceLastEventType(0, u32::MAX) };
    (seconds.is_finite() && seconds >= 0.0).then_some(seconds as u64)
}

#[cfg(windows)]
pub fn idle_seconds() -> Option<u64> {
    #[repr(C)]
    struct LastInput {
        size: u32,
        tick: u32,
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetLastInputInfo(info: *mut LastInput) -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetTickCount() -> u32;
    }
    let mut info = LastInput {
        size: std::mem::size_of::<LastInput>() as u32,
        tick: 0,
    };
    // SAFETY: the initialized LASTINPUTINFO buffer lives through the call. GetTickCount takes no pointers.
    unsafe {
        if GetLastInputInfo(&mut info) == 0 {
            None
        } else {
            Some(u64::from(GetTickCount().wrapping_sub(info.tick) / 1000))
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn idle_seconds() -> Option<u64> {
    None
}
