//! `<userData>/window-state.json`: the geometry every new app window starts from, written when an app window closes.
//! The shape is the Node app's electron-store file (`{"windowState": {x, y, width, height, isMaximized}}`, other keys
//! kept), so a file either app wrote opens in the other. It is read once; from then on the copy here is what new windows
//! start from. Each save goes to the core (`disk.writeKept`), whose stores' `write_kept` keeps the content on a full disk,
//! tries again on its 5 s doubling to a minute and tells main's one disk-full notice (`store.saveFailed`/`store.saved`
//! on main's own core connection), so the shell never tells Node of it. Without a running core the file is written
//! here.

use serde::Serialize;
use serde_json::{Value, json};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, LazyLock, Mutex, MutexGuard};
use std::time::Duration;

use crate::{log, profile_file};

const DEFAULT_WIDTH: f64 = 1400.0;
const DEFAULT_HEIGHT: f64 = 900.0;
pub const MIN_WIDTH: f64 = 800.0;
pub const MIN_HEIGHT: f64 = 600.0;
/// Each further live app window opens this much further down and right: all of them share one saved geometry, and N
/// windows on the same rectangle look like one.
const CASCADE: f64 = 28.0;

#[derive(Debug, PartialEq)]
pub struct Saved {
    pub position: Option<(f64, f64)>,
    pub width: f64,
    pub height: f64,
    pub maximized: bool,
}

/// What the file says, as electron-store's `get("windowState", {width: 1400, height: 900})` read it.
fn saved(doc: &Value) -> Saved {
    let state = &doc["windowState"];
    Saved {
        position: state["x"].as_f64().zip(state["y"].as_f64()),
        width: state["width"].as_f64().unwrap_or(DEFAULT_WIDTH),
        height: state["height"].as_f64().unwrap_or(DEFAULT_HEIGHT),
        maximized: state["isMaximized"] == true,
    }
}

/// The `win.create` geometry `window_bounds::for_create` places on the displays, for a window opened while `live` app
/// windows are open.
pub fn create_options(saved: &Saved, live: usize) -> Value {
    let mut options = json!({"width": saved.width, "height": saved.height});
    if let Some((x, y)) = saved.position {
        let offset = live as f64 * CASCADE;
        options["x"] = json!(x + offset);
        options["y"] = json!(y + offset);
        options["restoreBounds"] = json!(true);
    }
    options
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Closed {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    #[serde(rename = "isMaximized")]
    pub maximized: bool,
}

struct Store {
    file: PathBuf,
    doc: Value,
}

impl Store {
    fn open(file: PathBuf) -> Store {
        // conf's `clearInvalidConfig`: an unreadable file starts empty.
        let doc = std::fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}));
        Store { file, doc }
    }

    /// Takes `closed` as the geometry and answers the file's new text.
    fn set(&mut self, closed: &Closed) -> String {
        self.doc["windowState"] = json!(closed);
        self.text()
    }

    /// The file's text as electron-store wrote it (tab-indented).
    fn text(&self) -> String {
        let mut bytes = Vec::new();
        let mut serializer = serde_json::Serializer::with_formatter(
            &mut bytes,
            serde_json::ser::PrettyFormatter::with_indent(b"\t"),
        );
        self.doc
            .serialize(&mut serializer)
            .expect("a JSON value serializes");
        String::from_utf8(bytes).expect("JSON is UTF-8")
    }
}

/// Replaces `file` in one step: a temp file beside it, renamed over it. Only while no core runs.
fn write_file(file: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = file.parent().ok_or_else(|| io::Error::other("no folder"))?;
    std::fs::create_dir_all(dir)?;
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    profile_file::persist(temp, file)
}

static STORE: LazyLock<Mutex<Store>> = LazyLock::new(|| {
    Mutex::new(Store::open(
        crate::runtime().user_data.join("window-state.json"),
    ))
});

fn store() -> MutexGuard<'static, Store> {
    STORE.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn read() -> Saved {
    saved(&store().doc)
}

/// The save not yet handed to the core, and whether a sender runs. One sender at a time, so saves land in order; a
/// newer save replaces one that has not left yet.
struct Outbox {
    next: Option<String>,
    sending: bool,
}

static OUTBOX: Mutex<Outbox> = Mutex::new(Outbox {
    next: None,
    sending: false,
});
/// Told when the sender has nothing left (`flush`).
static SETTLED: Condvar = Condvar::new();

fn outbox() -> MutexGuard<'static, Outbox> {
    OUTBOX.lock().unwrap_or_else(|e| e.into_inner())
}

/// Saves the geometry of an app window that closes: handed to the core off the caller's (UI) thread.
pub fn save(closed: &Closed) {
    let (file, text) = {
        let mut store = store();
        let text = store.set(closed);
        (store.file.clone(), text)
    };
    let mut outbox = outbox();
    outbox.next = Some(text);
    if !outbox.sending {
        outbox.sending = true;
        std::thread::spawn(move || send_all(&file));
    }
}

fn send_all(file: &Path) {
    loop {
        let text = {
            let mut outbox = outbox();
            match outbox.next.take() {
                Some(text) => text,
                None => {
                    outbox.sending = false;
                    SETTLED.notify_all();
                    return;
                }
            }
        };
        deliver(file, &text, &write_through_core, &write_file);
    }
}

/// The core's `disk.writeKept` (`crates/base/src/disk/saves.rs`), waited for.
fn write_through_core(params: Value) -> Result<Option<Value>, Value> {
    crate::core_ipc::call_method("disk.writeKept", params)
        .and_then(crate::core_ipc::PendingCall::wait)
}

#[derive(Debug, PartialEq)]
enum Delivered {
    /// The core has it: written, or kept until the disk has room.
    Core,
    /// No core ran: written here.
    Local,
    /// Neither.
    Failed,
}

/// One save. The core writes it through its stores' `write_kept`, so a full disk keeps the content, tries again and
/// tells main's one disk-full notice (`store.saveFailed`/`store.saved` on main's connection, `core-saves.ts`) as for
/// any of its own stores. Without a running core it is written here, once.
fn deliver(
    file: &Path,
    text: &str,
    core: &dyn Fn(Value) -> Result<Option<Value>, Value>,
    write: &dyn Fn(&Path, &[u8]) -> io::Result<()>,
) -> Delivered {
    match core(json!({"file": file.to_string_lossy(), "text": text})) {
        Ok(_) => Delivered::Core,
        Err(error) if error["code"] != "core_exited" => {
            log::log(
                "window_state.save_failed",
                json!({"file": file.to_string_lossy(), "error": error}),
            );
            Delivered::Core
        }
        Err(_) => match write(file, text.as_bytes()) {
            Ok(()) => Delivered::Local,
            Err(error) => {
                log::log(
                    "window_state.save_failed",
                    json!({"file": file.to_string_lossy(), "error": error.to_string()}),
                );
                Delivered::Failed
            }
        },
    }
}

/// Before the process ends: waits up to `timeout` for the last save to be handed over; one still out by then is
/// written here, so a window closed by the quit keeps its geometry.
pub fn flush(timeout: Duration) {
    let outbox = outbox();
    let (outbox, waited) = SETTLED
        .wait_timeout_while(outbox, timeout, |outbox| outbox.sending)
        .unwrap_or_else(|e| e.into_inner());
    drop(outbox);
    if !waited.timed_out() {
        return;
    }
    let (file, text) = {
        let store = store();
        (store.file.clone(), store.text())
    };
    log::log(
        "window_state.flush_timeout",
        json!({"file": file.to_string_lossy()}),
    );
    if let Err(error) = write_file(&file, text.as_bytes()) {
        log::log(
            "window_state.save_failed",
            json!({"file": file.to_string_lossy(), "error": error.to_string()}),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    fn closed(maximized: bool) -> Closed {
        Closed {
            x: 10.0,
            y: 20.0,
            width: 1000.0,
            height: 700.0,
            maximized,
        }
    }

    #[test]
    fn a_file_the_node_app_wrote_opens_as_it_was_saved() {
        let doc = json!({"windowState": {"x": 30, "y": 40, "width": 1200, "height": 800, "isMaximized": true}});
        assert_eq!(
            saved(&doc),
            Saved {
                position: Some((30.0, 40.0)),
                width: 1200.0,
                height: 800.0,
                maximized: true
            }
        );
        assert_eq!(
            saved(&json!({})),
            Saved {
                position: None,
                width: 1400.0,
                height: 900.0,
                maximized: false
            }
        );
    }

    #[test]
    fn each_live_window_moves_the_next_one_28_px_down_and_right() {
        let at = saved(&json!({"windowState": {"x": 100, "y": 50, "width": 1200, "height": 800}}));
        assert_eq!(
            create_options(&at, 0),
            json!({"width": 1200.0, "height": 800.0, "x": 100.0, "y": 50.0, "restoreBounds": true})
        );
        assert_eq!(create_options(&at, 2)["x"], 156.0);
        assert_eq!(create_options(&at, 2)["y"], 106.0);
        // Never placed: the OS places it, whatever else is open.
        assert_eq!(
            create_options(&saved(&json!({})), 3),
            json!({"width": 1400.0, "height": 900.0})
        );
    }

    #[test]
    fn a_save_keeps_the_files_other_keys_and_reads_back() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("window-state.json");
        std::fs::write(
            &file,
            r#"{"other": 1, "windowState": {"width": 5, "height": 5}}"#,
        )
        .unwrap();
        let mut store = Store::open(file.clone());
        let text = store.set(&closed(true));
        assert!(text.contains("\n\t\"other\": 1"), "tab-indented: {text}");
        write_file(&file, text.as_bytes()).unwrap();
        let doc: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(doc["other"], 1);
        assert_eq!(
            saved(&doc),
            Saved {
                position: Some((10.0, 20.0)),
                width: 1000.0,
                height: 700.0,
                maximized: true
            }
        );
        std::fs::write(&file, "not json").unwrap();
        assert_eq!(Store::open(file).doc, json!({}));
    }

    #[test]
    fn the_core_writes_a_save_and_only_a_missing_core_leaves_it_to_the_shell() {
        let file = Path::new("/profile/window-state.json");
        let wrote = Cell::new(0);
        let write = |_: &Path, _: &[u8]| -> io::Result<()> {
            wrote.set(wrote.get() + 1);
            Ok(())
        };
        let asked = RefCell::new(Vec::new());
        let core = |answer: Result<Option<Value>, Value>| {
            let asked = &asked;
            move |params: Value| {
                asked.borrow_mut().push(params);
                answer.clone()
            }
        };
        assert_eq!(
            deliver(file, "{}", &core(Ok(Some(json!(true)))), &write),
            Delivered::Core
        );
        assert_eq!(
            asked.borrow()[0],
            json!({"file": "/profile/window-state.json", "text": "{}"})
        );
        // A full disk is the core's to retry and to tell main about: nothing is written here.
        let full = json!({"code": "io", "message": "ENOSPC: no space left on device"});
        assert_eq!(
            deliver(file, "{}", &core(Err(full)), &write),
            Delivered::Core
        );
        assert_eq!(wrote.get(), 0);
        let gone = json!({"code": "core_exited", "message": "momo-core is not running"});
        assert_eq!(
            deliver(file, "{}", &core(Err(gone.clone())), &write),
            Delivered::Local
        );
        assert_eq!(wrote.get(), 1);
        let broken = |_: &Path, _: &[u8]| -> io::Result<()> { Err(io::Error::other("denied")) };
        assert_eq!(
            deliver(file, "{}", &core(Err(gone)), &broken),
            Delivered::Failed
        );
    }
}
