mod feedback;
mod files;
mod log_tail;
mod reader;
mod recent;

use reader::Selection;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Once;

pub(crate) use feedback::{FeedbackRead, feedback_profile};

pub(crate) fn previous_run_end(profile: &Path, own_pid: u32) -> Value {
    let profile = if profile.as_os_str().is_empty() {
        Path::new(".")
    } else {
        profile
    };
    log_tail::previous_run_end(files::open(profile, false), own_pid)
}

/// Shell-owned report inputs for the current request. Called on a blocking worker, off both the
/// page thread and the core connection's reader. No filesystem path comes from the page.
pub(crate) fn facts() -> Value {
    let runtime = crate::runtime();
    let recent = recent::read(&runtime.user_data);
    let probes = reader::lines(&runtime.user_data, Selection::Probes);
    let software = crate::gpu::disabled();
    let rendering = if software { "software" } else { "hardware" };
    static LOGGED: Once = Once::new();
    LOGGED.call_once(|| {
        let features = crate::gpu::info()["features"].take();
        let status = features["gpu_compositing"].as_str().unwrap_or("unknown");
        crate::native_sink::write_runtime_line(json!({
            "source":"gpu-fallback", "message":format!("gpu_compositing: {status} ({rendering})"),
            "details":{"features":features}
        }));
    });
    json!({
        "system": crate::system_info::diagnostics(&runtime.app_package, &runtime.system_info, runtime.packaged),
        "display": {"rendering": rendering, "reducedMotion": crate::system::reduced_motion()},
        "logLines": recent, "probeLines": probes,
        "shellLines": reader::shell_events(&runtime.user_data),
    })
}
