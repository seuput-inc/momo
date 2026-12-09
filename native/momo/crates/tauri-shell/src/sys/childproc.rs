//! The shell's parent process, for the `shell.started` line: which pid started the shell and its executable's name.

use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};

/// Calls `visit` with every entry of one process snapshot (nothing when the snapshot fails).
fn each_process(mut visit: impl FnMut(&PROCESSENTRY32W)) {
    // SAFETY: a plain snapshot call; the handle is closed below.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return;
    }
    // SAFETY: PROCESSENTRY32W is plain data, all-zero is valid; `dwSize` is set before the first call as the API requires.
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    // SAFETY: `snapshot` is a live snapshot handle and `entry` a correctly sized, writable entry.
    let mut more = unsafe { Process32FirstW(snapshot, &mut entry) } != 0;
    while more {
        visit(&entry);
        // SAFETY: as above.
        more = unsafe { Process32NextW(snapshot, &mut entry) } != 0;
    }
    // SAFETY: the snapshot handle is ours and closed once.
    unsafe { CloseHandle(snapshot) };
}

/// The parent of `pid` and, while that parent still runs, its executable's file name.
pub fn parent_of(pid: u32) -> Option<(u32, Option<String>)> {
    let mut parent = None;
    each_process(|entry| {
        if entry.th32ProcessID == pid {
            parent = Some(entry.th32ParentProcessID);
        }
    });
    let parent = parent?;
    let mut name = None;
    each_process(|entry| {
        if entry.th32ProcessID == parent {
            let exe = &entry.szExeFile;
            let end = exe.iter().position(|c| *c == 0).unwrap_or(exe.len());
            name = Some(String::from_utf16_lossy(&exe[..end]));
        }
    });
    Some((parent, name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_parent_of_this_process_is_found() {
        let (parent, _) = parent_of(std::process::id()).unwrap();
        assert_ne!(parent, 0);
        assert_ne!(parent, std::process::id());
    }
}
