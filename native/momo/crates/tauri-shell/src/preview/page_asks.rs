//! The core's asks on one live Preview page (`crates/core/src/ipc/preview.rs`, Stage 2 B3-45, #431): print it to a
//! PDF and read the person's selection, which main's `savePdf`, `streamPdf` and `streamCopy` did over
//! `preview.hostIpcPort` with `printToPDF` and `executeJavaScriptInIsolatedWorld`. Main still names the page (its
//! logical tab table, `pageTarget`); the shell does the page's work and, for a save, the dialog and the file.
//!
//! - `previewPage.savePdf {wc, page, name}`: a save dialog over the window of the asking app page `wc`, at
//!   `<Downloads>/<name>.pdf` with the PDF filter, as main's `dialog.showSaveDialog` showed it; then `page` printed
//!   with its backgrounds and written there. A cancelled dialog answers null, else the path.
//! - `previewPage.pdf {page}`: `page` printed with its backgrounds, `{base64}`; the core holds the link's size cap.
//! - `previewPage.selection {page}`: `String(window.getSelection())` in a world of its own, so a page script cannot
//!   answer for it; the core cuts it to its length.
//!
//! Each runs on the blocking pool (`core_ipc.rs` `port_ask`). Only a page the Preview service holds is asked; any
//! other contents id is `gone`.

use super::{WireError, runtime, wire};
use serde_json::{Value, json};

/// The world `previewPage.selection` reads in: the page's own scripts never see it.
const SELECTION_WORLD: &str = "momo-preview-selection";
const SELECTION: &str = "String(window.getSelection?.() ?? '')";

pub(crate) fn core_asks(method: &str) -> bool {
    matches!(
        method,
        "previewPage.savePdf" | "previewPage.pdf" | "previewPage.selection"
    )
}

pub(crate) fn core_ask(method: &str, params: &Value) -> Result<Value, WireError> {
    let page = params["page"]
        .as_u64()
        .ok_or_else(|| WireError::new("invalid", "page is required"))?;
    match method {
        "previewPage.savePdf" => {
            let name = params["name"]
                .as_str()
                .filter(|name| !name.is_empty())
                .ok_or_else(|| WireError::new("invalid", "name is required"))?;
            // The page must still be the Preview's before a dialog asks the person anything.
            runtime().preview.pages.entry(page)?;
            let Some(path) = save_destination(params, name)? else {
                return Ok(Value::Null);
            };
            let pdf = block_on(print(page))?;
            std::fs::write(&path, pdf).map_err(crate::failed)?;
            Ok(json!(path))
        }
        "previewPage.pdf" => {
            use base64::Engine;
            let pdf = block_on(print(page))?;
            Ok(json!({"base64": base64::engine::general_purpose::STANDARD.encode(pdf)}))
        }
        "previewPage.selection" => block_on(selection(page)),
        _ => Err(WireError::new("unknown_method", method)),
    }
}

fn block_on<T>(work: impl Future<Output = T>) -> T {
    tokio::runtime::Handle::current().block_on(work)
}

async fn print(wc: u64) -> Result<Vec<u8>, WireError> {
    let entry = runtime().preview.pages.entry(wc)?;
    entry
        .page
        .pdf(json!({"printBackground": true}))
        .await
        .map_err(wire)
}

async fn selection(wc: u64) -> Result<Value, WireError> {
    let entry = runtime().preview.pages.entry(wc)?;
    let world = entry
        .page
        .isolated_world(SELECTION_WORLD)
        .await
        .map_err(wire)?;
    let result = entry
        .page
        .command(
            "Runtime.evaluate",
            json!({"expression": SELECTION, "contextId": world, "returnByValue": true}),
        )
        .await
        .map_err(wire)?;
    Ok(selection_text(&result))
}

/// The evaluated selection, or empty: a thrown script or a value that is not text reads as nothing selected.
fn selection_text(result: &Value) -> Value {
    if result.get("exceptionDetails").is_some() {
        return json!("");
    }
    json!(
        result
            .pointer("/result/value")
            .and_then(Value::as_str)
            .unwrap_or("")
    )
}

/// The save dialog's options: `<downloads>/<name>.pdf`, PDF files only.
fn save_options(downloads: &std::path::Path, name: &str) -> Value {
    json!({
        "defaultPath": downloads.join(format!("{name}.pdf")),
        "filters": [{"name": "PDF", "extensions": ["pdf"]}],
    })
}

/// The chosen file, over the window of the asking app page `params.wc`; None when cancelled.
#[cfg(any(windows, target_os = "macos"))]
fn save_destination(params: &Value, name: &str) -> Result<Option<String>, WireError> {
    #[cfg(windows)]
    use shell_core::sys::dialogs as native;
    #[cfg(target_os = "macos")]
    use shell_core::sys_mac::dialogs as native;

    let win = params["wc"]
        .as_u64()
        .and_then(|wc| {
            runtime()
                .registry
                .lock()
                .expect("registry")
                .page(wc)
                .and_then(|page| page.identity.win)
        })
        .ok_or_else(|| WireError::new("no_window", "No window to show the save dialog in"))?;
    let options = save_options(&runtime().downloads, name);
    let (send, receive) = std::sync::mpsc::channel();
    crate::native_chrome::dialog::present(
        Some(win),
        "dialog.saveDialog".into(),
        options,
        |owner, options| {
            Ok(native::save_dialog(
                owner,
                &shell_core::dialog_spec::FileDialogSpec::from_json(options),
            )?
            .map_or(Value::Null, Value::String))
        },
        move |result| {
            let _ = send.send(result);
        },
    );
    let chosen = receive
        .recv()
        .map_err(|_| WireError::new("failed", "the dialog could not be shown"))?
        .map_err(|message| WireError::new("failed", message))?;
    Ok(chosen
        .as_str()
        .filter(|path| !path.is_empty())
        .map(str::to_owned))
}

#[cfg(not(any(windows, target_os = "macos")))]
fn save_destination(_: &Value, _: &str) -> Result<Option<String>, WireError> {
    Err(WireError::new(
        "failed",
        "file dialogs need macOS or Windows",
    ))
}

#[cfg(test)]
mod tests {
    use super::{core_asks, save_options, selection_text};
    use serde_json::json;

    #[test]
    fn the_core_asks_only_a_pages_pdf_and_selection() {
        for method in [
            "previewPage.savePdf",
            "previewPage.pdf",
            "previewPage.selection",
        ] {
            assert!(core_asks(method), "{method}");
        }
        for method in ["previewPage.capture", "wc.cdp.send", "previewProfile.list"] {
            assert!(!core_asks(method), "{method}");
        }
    }

    #[test]
    fn a_selection_that_threw_or_is_not_text_reads_as_nothing() {
        assert_eq!(
            selection_text(&json!({"result": {"type": "string", "value": "picked"}})),
            json!("picked")
        );
        assert_eq!(
            selection_text(&json!({"result": {"value": "x"}, "exceptionDetails": {}})),
            json!("")
        );
        assert_eq!(selection_text(&json!({"result": {"value": 3}})), json!(""));
    }

    #[test]
    fn a_save_starts_in_downloads_with_the_pages_name() {
        let options = save_options(std::path::Path::new("/Users/me/Downloads"), "Docs");
        assert_eq!(
            options["defaultPath"],
            json!(std::path::Path::new("/Users/me/Downloads").join("Docs.pdf"))
        );
        assert_eq!(
            options["filters"],
            json!([{"name": "PDF", "extensions": ["pdf"]}])
        );
    }
}
