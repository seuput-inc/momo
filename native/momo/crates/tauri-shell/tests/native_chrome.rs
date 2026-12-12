#![allow(dead_code)]

#[path = "../src/accelerator.rs"]
mod accelerator;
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

use std::io::{BufReader, Write};
use std::sync::{LazyLock, Mutex, OnceLock, mpsc};
use std::time::Duration;

use conn::Listener;
use serde_json::{Value, json};
use wire::Incoming;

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

fn request(mut call: host::Call) {
    if call.method == "test.queued" {
        let mut cancelled = call.cancellation();
        ui::post(move || {
            let received = cancelled.try_recv().is_ok();
            call.ok(json!(received));
            if !received {
                // Answering an uncancelled request must release its registration as well.
                assert_eq!(
                    cancelled.try_recv(),
                    Err(tokio::sync::oneshot::error::TryRecvError::Closed)
                );
            }
        });
        return;
    }
    if let Some(call) = native_chrome::dispatch(call) {
        call.unsupported();
    }
}

fn answer(reader: &mut BufReader<conn::Conn>, expected: u64) -> Result<Value, wire::WireError> {
    match wire::read_frame(reader).unwrap().unwrap() {
        Incoming::Answer { id, result, bin } => {
            assert_eq!(id, expected);
            assert!(bin.is_none());
            result
        }
        other => panic!("expected answer, got {other:?}"),
    }
}

#[test]
fn native_requests_preserve_validation_gone_and_precancelled_answers() {
    // A deterministic scheduler lets cancellation reach the real backend before its UI work starts.
    #[cfg(windows)]
    let name = format!(r"\\.\pipe\momo-chrome-test-{}", std::process::id());
    #[cfg(unix)]
    let name = std::env::temp_dir()
        .join(format!("c{}", std::process::id()))
        .to_string_lossy()
        .into_owned();
    let listener = Listener::bind(&name).unwrap();
    let (closed_tx, closed_rx) = mpsc::channel();
    static CLOSED: OnceLock<mpsc::Sender<()>> = OnceLock::new();
    CLOSED.set(closed_tx).unwrap();
    host::serve(
        listener,
        "test-token".into(),
        json!({}),
        host::Handlers {
            request,
            event: |_, _, _| {},
            closed: || CLOSED.get().unwrap().send(()).unwrap(),
        },
    );
    let mut client = conn::connect(&name).unwrap();
    let mut reader = BufReader::new(client.try_clone().unwrap());
    client
        .write_all(&wire::request(
            1,
            "hello",
            json!({"token":"test-token"}),
            None,
        ))
        .unwrap();
    assert_eq!(answer(&mut reader, 1).unwrap()["protocol"], 1);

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
        client
            .write_all(&wire::request(id, method, params, None))
            .unwrap();
        if queued {
            ui::next();
        }
        assert_eq!(answer(&mut reader, id).unwrap_err().code, code);
    }

    client
        .write_all(&wire::request(
            7,
            "menu.popup",
            json!({
                "menuId":1,"template":[],"winId":1
            }),
            None,
        ))
        .unwrap();
    ui::next();
    assert_eq!(answer(&mut reader, 7).unwrap(), json!({"itemId":null}));

    client.write_all(&wire::request(8, "dialog.messageBox", json!({
        "winId":2,"options":{"buttons":["Continue","Back"],"cancelId":1,"checkboxChecked":true}
    }), None)).unwrap();
    client.write_all(&wire::cancel(8)).unwrap();
    for id in [11, 12] {
        client
            .write_all(&wire::request(id, "test.queued", json!({}), None))
            .unwrap();
    }
    client.write_all(&wire::cancel(11)).unwrap();
    // The reader answers this only after it has processed both preceding cancellations.
    client
        .write_all(&wire::request(9, "test.barrier", json!({}), None))
        .unwrap();
    assert_eq!(answer(&mut reader, 9).unwrap_err().code, "unsupported");
    ui::next();
    assert_eq!(
        answer(&mut reader, 8).unwrap(),
        json!({"response":1,"checkboxChecked":true})
    );
    for (id, cancelled) in [(11, true), (12, false)] {
        ui::next();
        assert_eq!(answer(&mut reader, id).unwrap(), json!(cancelled));
    }

    drop(client);
    drop(reader);
    closed_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    #[cfg(unix)]
    std::fs::remove_file(name).unwrap();
}
