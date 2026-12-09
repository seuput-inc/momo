//! Node's native desktop chrome: dialogs, notifications and popup menus over the shell's OS backends.
//! The application menu and the tray are the shell's own (app_menu.rs, tray.rs); Node asks only for popups.

use crate::node_host::Call;

#[path = "native_chrome/dialog.rs"]
pub mod dialog;
#[path = "native_chrome/menu.rs"]
pub mod menu;
#[path = "native_chrome/notification.rs"]
pub mod notification;

pub fn dispatch(call: Call) -> Option<Call> {
    let handler: fn(Call) = match call.method.as_str() {
        "menu.popup" => menu::handle,
        method => match method.split_once('.').map(|(namespace, _)| namespace) {
            Some("notification") => notification::handle,
            Some("dialog") => dialog::handle,
            _ => return Some(call),
        },
    };
    handler(call);
    None
}
