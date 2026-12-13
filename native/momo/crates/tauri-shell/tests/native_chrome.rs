#![allow(dead_code)]

#[path = "../src/accelerator.rs"]
mod accelerator;
#[cfg(windows)]
#[path = "../src/aumid.rs"]
mod aumid;
#[path = "../src/clipboard_password.rs"]
mod clipboard_password;
#[path = "../src/conn.rs"]
mod conn;
#[path = "../src/host.rs"]
mod host;
#[path = "../src/log.rs"]
mod log;
#[path = "../src/menu_model.rs"]
mod menu_model;
#[path = "../src/native_chrome.rs"]
mod native_chrome;
#[path = "../src/native_ui.rs"]
mod native_ui;
#[path = "../src/notify_spec.rs"]
mod notify_spec;
#[path = "../../base/src/relock.rs"]
mod relock;
#[path = "../src/shell_args.rs"]
mod shell_args;
#[cfg(windows)]
#[path = "../src/sys.rs"]
mod sys;
#[cfg(target_os = "macos")]
#[path = "../src/sys_mac.rs"]
mod sys_mac;
#[path = "../src/wire.rs"]
mod wire;
// `notification.*` hands a well-formed request to the shell's popup; these requests are refused before it.
mod notification_popup {
    pub mod window {
        pub fn show(_: &crate::notify_spec::ToastSpec) {}
        pub fn close(_: u64) -> bool {
            false
        }
    }
}

use serde_json::{Value, json};
use std::sync::{LazyLock, Mutex, mpsc};
use std::time::Duration;
mod native_sink {
    pub fn emit(_: &str, _: serde_json::Value) {}
}
mod ui {
    use super::*;
    type Job = Box<dyn FnOnce() + Send>;
    static QUEUE: LazyLock<(mpsc::Sender<Job>, Mutex<mpsc::Receiver<Job>>)> = LazyLock::new(|| {
        let (tx, rx) = mpsc::channel();
        (tx, Mutex::new(rx))
    });
    pub fn post(work: impl FnOnce() + Send + 'static) {
        QUEUE.0.send(Box::new(work)).unwrap();
    }
    pub fn run(work: impl FnOnce() + Send + 'static) {
        post(work);
    }
    pub fn next() {
        let job = QUEUE
            .1
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        job();
    }
    pub fn window_handle(id: u64) -> Option<isize> {
        (id == 1).then_some(0)
    }
}

fn request(method: &str, params: Value, queued: bool) -> Result<Value, wire::WireError> {
    let (tx, rx) = mpsc::channel();
    let call = host::Call::local(method, params, move |reply| tx.send(reply).unwrap());
    if let Some(call) = native_chrome::dispatch(call) {
        call.unsupported();
    }
    if queued {
        ui::next();
    }
    rx.recv_timeout(Duration::from_secs(5))
        .unwrap()
        .map(|r| r.0)
}
#[test]
fn native_requests_preserve_validation_and_gone_answers() {
    for (id, method, params, code, queued) in [
        (2, "menu.popup", json!({}), "invalid", false),
        (
            3,
            "menu.popup",
            json!({"menuId":1,"template":[],"winId":2}),
            "gone",
            true,
        ),
        // The application menu and the tray are the shell's own (app_menu.rs, tray.rs): Node no longer installs them.
        (
            4,
            "tray.op",
            json!({"trayId":99,"op":"destroy"}),
            "unsupported",
            false,
        ),
        (
            10,
            "menu.setApplication",
            json!({"menuId":1,"template":[]}),
            "unsupported",
            false,
        ),
        (5, "notification.close", json!({}), "invalid", false),
        (6, "dialog.unknown", json!({}), "unsupported", false),
    ] {
        assert_eq!(
            request(method, params, queued).unwrap_err().code,
            code,
            "case {id}"
        );
    }
    assert_eq!(
        request(
            "menu.popup",
            json!({"menuId":1,"template":[],"winId":1}),
            true
        )
        .unwrap(),
        json!({"itemId":null})
    );
}

#[cfg(feature = "test-automation")]
mod test_driver {
    pub fn dialog(_: &str) -> Option<serde_json::Value> {
        None
    }
}
