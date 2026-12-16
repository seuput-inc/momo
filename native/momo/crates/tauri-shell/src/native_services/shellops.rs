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

#[cfg(any(windows, test))]
mod worker;

/// Windows shell extensions can wait for other processes inside ShellExecuteExW or Explorer.
/// Give them their own STA. NSWorkspace stays on the AppKit thread. A rejected verb
/// must answer its caller immediately, with the same response shape as an OS refusal.
pub(crate) fn dispatch(work: impl FnOnce(Result<(), String>) + Send + 'static) {
    #[cfg(windows)]
    {
        use std::sync::LazyLock;
        static SHELL: LazyLock<Result<worker::Worker, String>> =
            LazyLock::new(worker::Worker::start);
        match SHELL.as_ref() {
            Ok(worker) => worker.dispatch(work),
            Err(error) => work(Err(error.clone())),
        }
    }
    #[cfg(not(windows))]
    ui::run(move || work(Ok(())));
}

/// A full queue and a system refusal have the same Electron openPath reply.
pub(crate) fn open_answer(result: Result<(), String>) -> Value {
    json!({ "error": result.err().unwrap_or_default() })
}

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
            dispatch(
                move |ready| match ready.and_then(|()| crate::external_open::open(&url)) {
                    Ok(()) => call.ok(json!({})),
                    Err(why) => {
                        log("shell.open_external_failed", json!({ "error": why }));
                        call.err("failed", why);
                    }
                },
            );
        }
        "shell.openPath" => {
            let path = call.str("path").unwrap_or_default();
            dispatch(move |ready| {
                call.ok(open_answer(ready.and_then(|()| native::open_path(&path))));
            });
        }
        "shell.showItemInFolder" => {
            let Some(path) = call.str("path") else {
                call.err("invalid", "shell.showItemInFolder needs a path");
                return;
            };
            dispatch(
                move |ready| match ready.and_then(|()| native::show_item_in_folder(&path)) {
                    Ok(()) => call.ok(json!({})),
                    Err(why) => call.err("failed", why),
                },
            );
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
