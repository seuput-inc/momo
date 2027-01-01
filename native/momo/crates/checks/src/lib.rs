//! What keeps long checks from eating hours: the computer's heavy slots (`heavy`), checks that rerun only what their
//! changed inputs require and survive a restart (`check`), the tests a change reaches (`affected`), and the local
//! commands of the `momo` CLI (`cli`).

mod affected;
mod board;
pub mod check;
pub mod cli;
pub mod development;
mod flaky;
pub mod heavy;
mod inputs;
pub mod keep;
#[cfg(target_os = "macos")]
pub mod open_files;
mod runner;
mod store;
mod sys;
mod watch;

/// Free and total bytes of a volume; the core's low-disk notice reads it too (`disk/low_space.rs`).
pub use sys::disk_space;
#[cfg(windows)]
pub use sys::windows_memory_pressure;
/// macOS memory and processes read in this process: `momo-agent`'s memory sampler and session processes.
#[cfg(target_os = "macos")]
pub use sys::{MemorySysctl, ProcessInfo, memory_sysctl, process_info};
pub use watch::{PauseControl, Watch};

/// Shared by the local checks process and the desktop's spawn environment.
pub const GIT_SELECTOR_VARS: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_PREFIX",
    "GIT_SUPER_PREFIX",
];
