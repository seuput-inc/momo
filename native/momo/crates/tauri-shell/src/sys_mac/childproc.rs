//! The shell's parent process on macOS, for the `shell.started` line: a process's arguments from `KERN_PROCARGS2`
//! (the parent's first one is its executable).

use std::ffi::c_void;

use shell_core::childproc::procargs_arguments;

unsafe extern "C" {
    fn sysctl(
        name: *mut i32,
        namelen: u32,
        old: *mut c_void,
        oldlen: *mut usize,
        new: *mut c_void,
        newlen: usize,
    ) -> i32;
}

const CTL_KERN: i32 = 1;
const KERN_ARGMAX: i32 = 8;
const KERN_PROCARGS2: i32 = 49;

fn argmax() -> usize {
    let mut name = [CTL_KERN, KERN_ARGMAX];
    let mut value: i32 = 0;
    let mut size = std::mem::size_of::<i32>();
    // SAFETY: two ints of name, and `value`/`size` describe a live i32 the call writes.
    let read = unsafe {
        sysctl(
            name.as_mut_ptr(),
            2,
            (&raw mut value).cast(),
            &raw mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if read == 0 {
        usize::try_from(value).unwrap_or(1 << 20)
    } else {
        1 << 20
    }
}

/// The arguments of `pid` as they were at its exec; None for a process this user may not read, a zombie or one gone.
pub fn arguments(pid: u32) -> Option<Vec<String>> {
    let mut buffer = vec![0u8; argmax()];
    let mut name = [CTL_KERN, KERN_PROCARGS2, i32::try_from(pid).ok()?];
    let mut size = buffer.len();
    // SAFETY: `name` is three live ints; `buffer` is valid for writes of `size` bytes, the most the call writes, and it
    // sets `size` to what it wrote; nothing is set (null, 0).
    let read = unsafe {
        sysctl(
            name.as_mut_ptr(),
            3,
            buffer.as_mut_ptr().cast(),
            &raw mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if read != 0 {
        return None;
    }
    procargs_arguments(&buffer[..size.min(buffer.len())])
}

#[cfg(test)]
mod tests {
    #[test]
    fn this_process_reads_its_own_arguments() {
        let args = super::arguments(std::process::id()).unwrap();
        assert!(!args.is_empty());
    }
}
