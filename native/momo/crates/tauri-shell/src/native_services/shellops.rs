//! `shell.*` (PROTOCOL.md §8): hand a URL or a path to the system, reveal an item in the file manager, move an item
//! to the trash, beep. `openPath` never fails as a request: Electron answers its error as text. A URL goes through
//! `external_open::open`, which a test build records instead of opening.

use crate::wire::WireError;
use serde_json::{Value, json};

use crate::host::Call;
use crate::log::log;
use crate::ui;

#[cfg(windows)]
use crate::sys::shellops as native;
#[cfg(target_os = "macos")]
use crate::sys_mac::shellops as native;

/// Both the core and a hosted tab use the system trash on a worker thread.
pub(crate) fn trash(params: &Value) -> Result<Value, WireError> {
    let path = params["path"]
        .as_str()
        .ok_or_else(|| WireError::invalid("shell.trashItem needs a path"))?;
    #[cfg(feature = "test-automation")]
    if crate::test_driver::trash(path)? {
        return Ok(json!({}));
    }
    native::trash_item(path).map_err(crate::failed)?;
    Ok(json!({}))
}

pub fn handle(call: Call) {
    match call.method.as_str() {
        "shell.openExternal" | "shell.openPageExternal" => {
            if call.method == "shell.openPageExternal"
                && !call.params["url"]
                    .as_str()
                    .is_some_and(crate::shell_args::page_external_url)
            {
                call.ok(json!({}));
                return;
            }
            let Some(url) = call.str("url") else {
                call.err("invalid", "shell.openExternal needs a url");
                return;
            };
            ui::run(move || match crate::external_open::open(&url) {
                Ok(()) => call.ok(json!({})),
                Err(why) => {
                    log("shell.open_external_failed", json!({ "error": why }));
                    call.err("failed", why);
                }
            });
        }
        "shell.openPath" => {
            let path = call.str("path").unwrap_or_default();
            ui::run(move || {
                let error = native::open_path(&path).err().unwrap_or_default();
                call.ok(json!({ "error": error }));
            });
        }
        "shell.showItemInFolder" => {
            let Some(path) = call.str("path") else {
                call.err("invalid", "shell.showItemInFolder needs a path");
                return;
            };
            ui::run(move || match native::show_item_in_folder(&path) {
                Ok(()) => call.ok(json!({})),
                Err(why) => call.err("failed", why),
            });
        }
        "shell.trashItem" => {
            let work = move || match trash(&call.params) {
                Ok(value) => call.ok(value),
                Err(error) => call.err(&error.code, error.message),
            };
            if let Err(error) = std::thread::Builder::new().name("trash".into()).spawn(work) {
                log(
                    "shell.trash_thread_failed",
                    json!({ "error": error.to_string() }),
                );
            }
        }
        "shell.beep" => ui::run(move || {
            native::beep();
            call.ok(json!({}));
        }),
        _ => call.unsupported(),
    }
}
