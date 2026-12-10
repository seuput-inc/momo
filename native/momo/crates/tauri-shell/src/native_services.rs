use crate::node_host::Call;

pub mod clipboard;
#[path = "diagnostic_logs/mod.rs"]
pub mod diagnostic_logs;
pub mod power;
pub mod screen;
pub mod shellops;
pub mod system;
#[path = "watchdog/mod.rs"]
pub mod watchdog;

pub fn dispatch(call: Call) -> Option<Call> {
    let handler: fn(Call) = match call.method.split_once('.').map(|(namespace, _)| namespace) {
        _ if matches!(
            call.method.as_str(),
            "system.watchFolderPrompts" | "system.unwatchFolderPrompts"
        ) =>
        {
            crate::folder_prompts::handle
        }
        Some("clipboard") => clipboard::handle,
        Some("macPermissions") => crate::mac_permissions::handle,
        Some("power") => power::handle,
        Some("screen") => screen::handle,
        Some("shell") => shellops::handle,
        Some("system") => system::handle,
        Some("theme") => crate::theme::handle,
        _ => return Some(call),
    };
    handler(call);
    None
}
