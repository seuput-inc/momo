//! `menu.popup` (PROTOCOL.md §7): native popup menus (the application menu is `app_menu.rs`'). The platform code is
//! `crate::sys::menu` (Win32) or `crate::sys_mac::menu` (AppKit); the template walking is
//! `crate::menu_model`. Everything here runs on the UI thread.

use crate::menu_model::{self, Item};
use serde_json::{Value, json};

use crate::host::Call;
use crate::ui;

#[cfg(windows)]
use crate::sys::menu as platform;
#[cfg(target_os = "macos")]
use crate::sys_mac::menu as platform;

pub fn handle(call: Call) {
    match call.method.as_str() {
        "menu.popup" => popup_request(call),
        _ => call.unsupported(),
    }
}

/// The platform's scale for pictures that belong to no window (the tray's icon).
pub fn display_scale() -> f64 {
    platform::system_scale()
}

fn menu_id(call: &Call) -> Option<u64> {
    call.params.get("menuId").and_then(Value::as_u64)
}

fn popup_request(call: Call) {
    let Some(menu_id) = menu_id(&call) else {
        return call.err("invalid", "menu.popup needs a menuId");
    };
    let items =
        match menu_model::parse_template(call.params.get("template").unwrap_or(&Value::Null)) {
            Ok(items) => items,
            Err(message) => return call.err("invalid", format!("menu.popup: {message}")),
        };
    let win_id = call.params.get("winId").and_then(Value::as_u64);
    let at = match (
        call.params.get("x").and_then(Value::as_f64),
        call.params.get("y").and_then(Value::as_f64),
    ) {
        (Some(x), Some(y)) => Some((x, y)),
        _ => None,
    };
    #[cfg(target_os = "macos")]
    let empty = items.is_empty();
    let show = move || {
        let owner = match win_id {
            Some(id) => match ui::window_handle(id) {
                Some(handle) => handle,
                None => return call.err("gone", format!("menu.popup: window {id} does not exist")),
            },
            None => 0,
        };
        match run_popup(menu_id, &items, owner, at) {
            Ok(item_id) => call.ok(json!({ "itemId": item_id })),
            Err(message) => call.err("failed", format!("menu.popup: {message}")),
        }
    };
    #[cfg(target_os = "macos")]
    if !empty {
        return crate::sys_mac::on_main(show);
    }
    // No menu tracking for an empty template. Keep the normal validation and gone reply.
    ui::post(show);
}

/// Shows `items` as a popup menu and returns the id of the chosen item (`None`: dismissed), reporting `menu.event`
/// `will-show` and `will-close` around it. `owner` is a window handle (0: none), `at` a point in DIP of its content
/// (`None`: the cursor). Blocks in the platform's menu loop until the menu closes. UI thread.
pub fn run_popup(
    menu_id: u64,
    items: &[Item],
    owner: isize,
    at: Option<(f64, f64)>,
) -> Result<Option<String>, String> {
    let popup = menu_model::build_popup(items, cfg!(target_os = "macos"));
    if popup.entries.is_empty() {
        return Ok(None);
    }
    let event = move |name: &'static str| {
        crate::native_sink::emit("menu.event", json!({ "menuId": menu_id, "name": name }))
    };
    let chosen = platform::popup(
        owner,
        &popup.entries,
        at,
        || event("will-show"),
        || event("will-close"),
    )?;
    Ok(chosen.and_then(|cmd| popup.id_of(cmd)).map(String::from))
}
