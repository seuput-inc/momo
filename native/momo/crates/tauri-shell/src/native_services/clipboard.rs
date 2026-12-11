//! `clipboard.*` (PROTOCOL.md §8): the system clipboard as plain text.

use serde_json::json;

use crate::host::Call;
use crate::ui;

#[cfg(windows)]
use crate::sys::clipboard as native;
#[cfg(target_os = "macos")]
use crate::sys_mac::clipboard as native;

pub fn handle(call: Call) {
    match call.method.as_str() {
        "clipboard.readText" => ui::run(move || match native::read_text() {
            Ok(text) => call.ok(json!({ "text": text })),
            Err(why) => call.err("failed", why),
        }),
        "clipboard.writeText" => {
            let Some(text) = call.str("text") else {
                call.err("invalid", "clipboard.writeText needs a text");
                return;
            };
            ui::run(move || match native::write_text(&text) {
                Ok(()) => call.ok(json!({})),
                Err(why) => call.err("failed", why),
            });
        }
        "clipboard.writePassword" => ui::run(move || {
            let Some(text) = call.params["text"].as_str().filter(|text| !text.is_empty()) else {
                call.err("invalid", "clipboard.writePassword needs non-empty text");
                return;
            };
            match write_password(text) {
                Ok(()) => call.ok(json!({})),
                Err(why) => call.err("failed", why),
            }
        }),
        _ => call.unsupported(),
    }
}

/// Puts `text` in the clipboard's password slot and clears it after its timeout if it is still there (main's
/// `clipboard.writePassword`, and the core's ask of the same name, `core_shell.rs`). UI thread.
pub(crate) fn write_password(text: &str) -> Result<(), String> {
    let copy = native::write_password(text)?;
    copy.schedule(|ms, copy| ui::post_delayed(ms, move || native::expire(copy)));
    Ok(())
}
