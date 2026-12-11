//! What the core asks of the OS's shell on the shell's port (`core_ipc.rs`, PROTOCOL.md › "core → shell port"): open a
//! path with its registered handler (`shell.openPath`), show an item in the file manager (`shell.revealPath`) and hand
//! a URL to the system (`shell.openExternal`), and put a password in the clipboard's password slot, cleared after its
//! timeout (`clipboard.writePassword`). Every ask runs on the UI thread, through the same OS calls main's `shell.*` and
//! `clipboard.*` requests use (`native_services/shellops.rs`, `native_services/clipboard.rs`), so a core needs no Node
//! to reach them.

use serde_json::{Value, json};

use crate::wire::WireError;

/// The OS calls behind the asks: the system's in the app, recorders in a test.
struct Ops {
    open_path: fn(&str) -> Result<(), String>,
    reveal: fn(&str) -> Result<(), String>,
    open_external: fn(&str) -> Result<(), String>,
    write_password: fn(&str) -> Result<(), String>,
}

#[cfg(any(windows, target_os = "macos"))]
const SYSTEM: Ops = {
    #[cfg(windows)]
    use crate::sys::shellops as native;
    #[cfg(target_os = "macos")]
    use crate::sys_mac::shellops as native;
    Ops {
        open_path: native::open_path,
        reveal: native::show_item_in_folder,
        open_external: crate::external_open::open,
        write_password: crate::native_services::clipboard::write_password,
    }
};

#[cfg(not(any(windows, target_os = "macos")))]
const SYSTEM: Ops = {
    fn none(_: &str) -> Result<(), String> {
        Err("no system shell on this OS".into())
    }
    Ops {
        open_path: none,
        reveal: none,
        open_external: crate::external_open::open,
        write_password: none,
    }
};

/// Whether `method` is one of the asks this module answers.
pub(crate) fn asks(method: &str) -> bool {
    matches!(
        method,
        "shell.openPath" | "shell.revealPath" | "shell.openExternal" | "clipboard.writePassword"
    )
}

/// Answers the core's `method` ask. UI thread.
pub(crate) fn run(method: &str, params: &Value) -> Result<Value, WireError> {
    run_with(&SYSTEM, method, params)
}

fn text<'a>(params: &'a Value, key: &str, method: &str) -> Result<&'a str, WireError> {
    params[key]
        .as_str()
        .ok_or_else(|| WireError::new("invalid", format!("{method} needs a {key}")))
}

/// `shell.openPath` answers `{error}` as Electron's `shell.openPath` resolves: empty when the handler took the path,
/// the system's reason otherwise, never a failed request. `shell.revealPath` (main's `shell.showItemInFolder`) and
/// `shell.openExternal` answer `{}` or fail `failed` with the system's reason; so does `clipboard.writePassword`, which
/// refuses empty text as main's request does.
fn run_with(ops: &Ops, method: &str, params: &Value) -> Result<Value, WireError> {
    match method {
        "shell.openPath" => {
            let path = text(params, "path", method)?;
            let error = (ops.open_path)(path).err().unwrap_or_default();
            Ok(json!({ "error": error }))
        }
        "shell.revealPath" => {
            let path = text(params, "path", method)?;
            (ops.reveal)(path)
                .map(|()| json!({}))
                .map_err(|why| WireError::new("failed", why))
        }
        "shell.openExternal" => {
            let url = text(params, "url", method)?;
            (ops.open_external)(url).map(|()| json!({})).map_err(|why| {
                crate::log::log("shell.open_external_failed", json!({ "error": why }));
                WireError::new("failed", why)
            })
        }
        "clipboard.writePassword" => {
            let text = text(params, "text", method)?;
            if text.is_empty() {
                return Err(WireError::new(
                    "invalid",
                    format!("{method} needs non-empty text"),
                ));
            }
            (ops.write_password)(text)
                .map(|()| json!({}))
                .map_err(|why| WireError::new("failed", why))
        }
        _ => Err(WireError::new("unknown_method", method)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static SEEN: Mutex<Vec<(&'static str, String)>> = Mutex::new(Vec::new());
    // Both tests read SEEN.
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

    fn record(kind: &'static str, arg: &str) -> Result<(), String> {
        SEEN.lock().unwrap().push((kind, arg.to_owned()));
        if arg.contains("missing") {
            Err(format!("'{arg}' does not exist"))
        } else {
            Ok(())
        }
    }

    const RECORD: Ops = Ops {
        open_path: |path| record("open", path),
        reveal: |path| record("reveal", path),
        open_external: |url| record("external", url),
        write_password: |text| record("password", text),
    };

    #[test]
    fn answers_each_ask_with_the_shape_its_caller_reads() {
        let _one = ONE_AT_A_TIME.lock().unwrap();
        SEEN.lock().unwrap().clear();
        let open = |path: &str| run_with(&RECORD, "shell.openPath", &json!({ "path": path }));
        assert_eq!(open("/w/a.txt").unwrap(), json!({"error": ""}));
        // A refusal is the answer's text, as Electron's openPath resolves it, not a failed request.
        assert_eq!(
            open("/w/missing").unwrap(),
            json!({"error": "'/w/missing' does not exist"})
        );
        assert_eq!(
            run_with(&RECORD, "shell.revealPath", &json!({"path": "/w"})).unwrap(),
            json!({})
        );
        let refused = run_with(&RECORD, "shell.revealPath", &json!({"path": "/missing"}));
        assert_eq!(refused.unwrap_err().code, "failed");
        assert_eq!(
            run_with(
                &RECORD,
                "shell.openExternal",
                &json!({"url": "https://x.test"})
            )
            .unwrap(),
            json!({})
        );
        assert_eq!(
            run_with(&RECORD, "clipboard.writePassword", &json!({"text": "tok"})).unwrap(),
            json!({})
        );
        assert_eq!(
            *SEEN.lock().unwrap(),
            [
                ("open", "/w/a.txt".to_owned()),
                ("open", "/w/missing".to_owned()),
                ("reveal", "/w".to_owned()),
                ("reveal", "/missing".to_owned()),
                ("external", "https://x.test".to_owned()),
                ("password", "tok".to_owned()),
            ]
        );
    }

    #[test]
    fn refuses_an_ask_without_its_argument_before_any_os_call() {
        let _one = ONE_AT_A_TIME.lock().unwrap();
        SEEN.lock().unwrap().clear();
        for (method, params) in [
            ("shell.openPath", json!({})),
            ("shell.revealPath", json!({"path": 3})),
            ("shell.openExternal", json!({"path": "/w"})),
            ("clipboard.writePassword", json!({})),
            ("clipboard.writePassword", json!({"text": ""})),
        ] {
            assert_eq!(
                run_with(&RECORD, method, &params).unwrap_err().code,
                "invalid"
            );
        }
        assert_eq!(
            run_with(&RECORD, "shell.trashItem", &json!({"path": "/w"}))
                .unwrap_err()
                .code,
            "unknown_method"
        );
        assert!(SEEN.lock().unwrap().is_empty());
        assert!(asks("shell.openPath") && asks("shell.revealPath") && asks("shell.openExternal"));
        assert!(asks("clipboard.writePassword"));
        assert!(!asks("shell.trashItem") && !asks("win.create"));
    }
}
