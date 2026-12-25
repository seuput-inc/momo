//! One presenter for page, Preview and host dialogs. Resolve the owner only once
//! we reach the UI thread. Windows tracks a modal dialog on its own thread.
//! AppKit returns to the main queue and calls the completion when it closes.

use crate::host::Call;
use crate::log::log;
use crate::ui;
use serde_json::{Value, json};
use shell_core::dialog_spec::{FileDialogSpec, MessageBoxResult, MessageBoxSpec};

pub(crate) enum Dialog {
    Message(MessageBoxSpec),
    Open(FileDialogSpec),
    Save(FileDialogSpec),
}

pub(crate) fn message(result: MessageBoxResult) -> Value {
    json!({ "response":result.response, "checkboxChecked":result.checkbox_checked })
}

fn host_result(method: &str, value: Value) -> Value {
    match method {
        "dialog.openDialog" => {
            if value.is_null() {
                json!({"canceled":true,"filePaths":[]})
            } else {
                json!({"canceled":false,"filePaths":value})
            }
        }
        "dialog.saveDialog" => {
            json!({"canceled":value.is_null(),"filePath":value.as_str().unwrap_or_default()})
        }
        _ => value,
    }
}

/// A test's answer in the host's reply shape (`host_result`), as the value [`present`] hands on.
#[cfg(any(test, feature = "test-automation"))]
fn chosen(method: &str, answer: Value) -> Value {
    let key = match method {
        "dialog.openDialog" => "filePaths",
        "dialog.saveDialog" => "filePath",
        _ => return answer,
    };
    if answer["canceled"] == true {
        Value::Null
    } else {
        answer[key].clone()
    }
}

pub fn handle(call: Call) {
    let options = &call.params["options"];
    let dialog = match call.method.as_str() {
        "dialog.messageBox" => Dialog::Message(MessageBoxSpec::from_json(options)),
        "dialog.openDialog" => Dialog::Open(FileDialogSpec::from_json(options)),
        "dialog.saveDialog" => Dialog::Save(FileDialogSpec::from_json(options)),
        _ => return call.unsupported(),
    };
    let win = call.params["winId"].as_u64();
    present(
        win,
        call.method.clone(),
        dialog,
        move |answer| match answer {
            Ok(value) => {
                let result = host_result(&call.method, value);
                call.ok(result);
            }
            Err(why) => call.err("failed", why),
        },
    );
}

#[cfg(windows)]
fn show(owner: isize, dialog: Dialog) -> Result<Value, String> {
    use shell_core::{dialog_spec::DialogCancel, sys::dialogs};
    match dialog {
        Dialog::Message(spec) => {
            dialogs::message_box(owner, &spec, &DialogCancel::default()).map(message)
        }
        Dialog::Open(spec) => dialogs::open_dialog(owner, &spec).map(|paths| json!(paths)),
        Dialog::Save(spec) => dialogs::save_dialog(owner, &spec).map(|path| json!(path)),
    }
}

pub(crate) fn present(
    win: Option<u64>,
    method: String,
    dialog: Dialog,
    done: impl FnOnce(Result<Value, String>) + Send + 'static,
) {
    // Every dialog passes here, the pages' own (`page_dialogs`) and the host's: a test answers it, none is shown.
    #[cfg(feature = "test-automation")]
    if let Some(answer) = crate::test_driver::dialog(&method) {
        return done(Ok(chosen(&method, answer)));
    }
    let finish = move |result: Result<Value, String>| {
        if let Err(why) = &result {
            log("dialog.failed", json!({ "method": method, "error": why }));
        }
        done(result);
    };
    #[cfg(target_os = "macos")]
    crate::sys_mac::on_main(move || {
        let owner = win.and_then(ui::window_handle).filter(|p| *p != 0);
        // A close may have overtaken the GCD task. Do not turn its sheet into
        // an ownerless dialog that survives the requesting window.
        if win.is_some() && owner.is_none() {
            let cancelled = match dialog {
                Dialog::Message(spec) => message(MessageBoxResult {
                    response: spec.cancel_id,
                    checkbox_checked: spec.checkbox_checked,
                }),
                _ => Value::Null,
            };
            return finish(Ok(cancelled));
        }
        crate::sys_mac::dialogs::present(owner, dialog, finish);
    });
    #[cfg(windows)]
    ui::run(move || {
        let owner = win.and_then(ui::window_handle).unwrap_or(0);
        if let Err(error) = std::thread::Builder::new()
            .name("dialog".into())
            .spawn(move || finish(show(owner, dialog)))
        {
            log("dialog.thread_failed", json!({"error": error.to_string()}));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tests_answer_reads_as_the_panels_own_for_a_page_and_the_host() {
        for (method, answer, value) in [
            (
                "dialog.saveDialog",
                json!({"canceled":false,"filePath":"a"}),
                json!("a"),
            ),
            (
                "dialog.saveDialog",
                json!({"canceled":true,"filePath":""}),
                Value::Null,
            ),
            (
                "dialog.openDialog",
                json!({"canceled":false,"filePaths":["a","b"]}),
                json!(["a", "b"]),
            ),
            (
                "dialog.messageBox",
                json!({"response":0,"checkboxChecked":false}),
                json!({"response":0,"checkboxChecked":false}),
            ),
        ] {
            assert_eq!(chosen(method, answer.clone()), value, "{method}");
            assert_eq!(host_result(method, value), answer, "{method}");
        }
    }

    #[test]
    fn panel_cancellation_is_null_for_pages_and_keeps_the_host_reply_shape() {
        assert_eq!(
            host_result("dialog.saveDialog", Value::Null),
            json!({"canceled":true,"filePath":""})
        );
        assert_eq!(
            host_result("dialog.openDialog", Value::Null),
            json!({"canceled":true,"filePaths":[]})
        );
        assert_eq!(
            host_result("dialog.openDialog", json!(["a", "b"])),
            json!({"canceled":false,"filePaths":["a","b"]})
        );
        assert_eq!(
            host_result("dialog.saveDialog", json!("a")),
            json!({"canceled":false,"filePath":"a"})
        );
    }
}
