//! Node's native desktop chrome: dialogs and popup menus over the shell's OS backends.
//! The application menu and the tray are the shell's own (app_menu.rs, tray.rs); Node asks only for popups.

use crate::host::Call;

#[path = "native_chrome/dialog.rs"]
pub mod dialog;
#[path = "native_chrome/menu.rs"]
pub mod menu;

pub fn dispatch(call: Call) -> Option<Call> {
    let handler: fn(Call) = match call.method.as_str() {
        "menu.popup" => menu::handle,
        method if method.starts_with("dialog.") => dialog::handle,
        _ => return Some(call),
    };
    handler(call);
    None
}
