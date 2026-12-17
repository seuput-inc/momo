//! The desktop owner reserves a pair of ids while it waits for the core to ask us to create its
//! desktop window. The three operations run on the UI thread. On connection loss an abandon
//! can therefore withdraw a create still in transit or dispose of one whose answer was lost.

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Mutex, mpsc};
use std::time::Duration;

use crate::wire::WireError;
use crate::{create_window, destroy_app, number, runtime};

fn ids(params: &Value) -> Result<(u64, u64), WireError> {
    Ok((number(params, "winId")?, number(params, "wcId")?))
}

pub(super) fn reserve(params: &Value) -> Result<Value, WireError> {
    let (win, wc) = ids(params)?;
    runtime()
        .registry
        .lock()
        .expect("registry")
        .reserve_app(win, wc)
        .map_err(|message| WireError::new("invalid", message))?;
    Ok(Value::Null)
}

pub(super) fn abandon(params: &Value) -> Result<Value, WireError> {
    let (win, wc) = ids(params)?;
    let made = {
        let mut registry = runtime().registry.lock().expect("registry");
        registry.abandon_reservation(win, wc);
        registry
            .by_window(win)
            .is_some_and(|page| page.identity.wc == wc)
    };
    if made {
        destroy_app(wc, None);
    }
    Ok(Value::Null)
}

pub(super) fn create(params: &Value) -> Result<bool, WireError> {
    if runtime().quit.lock().expect("quit chain").approved() {
        let (win, wc) = ids(params)?;
        runtime()
            .registry
            .lock()
            .expect("registry")
            .abandon_reservation(win, wc);
        return Ok(false);
    }
    create_window(params, true).map(|_| true)
}

/// Ids increase in reservation order. A late snapshot can update a published window but
/// must never put a closed or abandoned one back into a subsequent generation.
static WINDOWS: Mutex<BTreeMap<u64, Value>> = Mutex::new(BTreeMap::new());

pub(crate) fn snapshots() -> Vec<Value> {
    WINDOWS
        .lock()
        .expect("desktop windows")
        .values()
        .cloned()
        .collect()
}

pub(crate) fn published(wc: u64) -> bool {
    WINDOWS.lock().expect("desktop windows").contains_key(&wc)
}

#[cfg(test)]
#[test]
fn replacement_core_receives_the_last_visibility_even_without_another_layout_save() {
    let wc = 8191;
    WINDOWS
        .lock()
        .unwrap()
        .insert(wc, json!({"win":wc,"cwd":"/work"}));
    let recovered = || {
        snapshots()
            .into_iter()
            .find(|window| window["win"] == wc)
            .unwrap()
    };
    update(&json!({"win":wc,"streamsPaused":true}));
    update(&json!({"win":wc,"layout":{"tabs":[]}}));
    let hidden = recovered();
    update(&json!({"win":wc,"streamsPaused":false}));
    let shown = recovered();
    WINDOWS.lock().unwrap().remove(&wc);
    assert_eq!(hidden["streamsPaused"], true);
    assert_eq!(shown["streamsPaused"], false);
    assert_eq!(shown["layout"], json!({"tabs":[]}));
    assert_eq!(shown["cwd"], "/work");
}

pub(crate) fn update(data: &Value) {
    if let Some(wc) = data["win"].as_u64()
        && let Some(window) = WINDOWS.lock().expect("desktop windows").get_mut(&wc)
    {
        for key in ["layout", "cwd", "streamsPaused"] {
            if let Some(value) = data.get(key) {
                window[key] = value.clone();
            }
        }
    }
}

pub(crate) fn closed(wc: u64) {
    WINDOWS.lock().expect("desktop windows").remove(&wc);
    let _ = crate::core_ipc::call_method("worktree.promptWithdraw", json!({"win":wc}));
    let _ = crate::core_ipc::call_method(
        "desktop.window",
        json!({"action":"close","win":wc,"quitting":crate::entry::quit_approved()}),
    );
}

fn page_url(request: &Value) -> String {
    let mut url = crate::registry::dev_server_origin()
        .map(|origin| format!("{origin}/"))
        .unwrap_or_else(|| "app://momo/index.html".into());
    if std::env::var("MOMO_STYLEGUIDE").as_deref() == Ok("1") {
        url.push_str("#/styleguide");
    } else if request["page"] == "board" {
        url.push_str("#/board");
    }
    url
}

fn gone() -> WireError {
    WireError::new("window_closed", "The desktop window closed")
}

/// Use the same initialization barrier, profile migration, trusted URL and slot assignment
/// as a hosted app page. The callback may arrive much later than the UI task.
fn load(win: u64, wc: u64, cwd: Value, url: String) -> Result<(), WireError> {
    let (send, receive) = mpsc::channel();
    runtime()
        .app
        .run_on_main_thread(move || {
            crate::wc_op(crate::host::Call::local(
                "wc.op",
                json!({"op":"loadURL","wcId":wc,"args":{"url":url}}),
                move |result| {
                    let _ = send.send(result.map(|_| ()));
                },
            ));
        })
        .map_err(crate::failed)?;
    receive
        .recv_timeout(Duration::from_secs(60))
        .map_err(crate::failed)??;
    crate::entry::on_ui(move || {
        if crate::entry::quit_approved()
            || runtime()
                .registry
                .lock()
                .expect("registry")
                .by_window(win)
                .is_none_or(|p| p.identity.wc != wc)
        {
            return Err(gone());
        }
        WINDOWS
            .lock()
            .expect("desktop windows")
            .insert(wc, json!({"win":wc,"cwd":cwd}));
        Ok(())
    })
    .ok_or_else(gone)??;
    crate::cores::call("desktop.window", json!({"action":"publish","win":wc}))?;
    Ok(())
}

/// Runs on the startup or entry thread. Do not retry a lost create receipt: the
/// reservation must be withdrawn even if its UI task has yet to run.
pub(crate) fn spawn(mut request: Value) -> Result<Value, WireError> {
    crate::cores::ensure_desktop()?;
    loop {
        let presence = request["presence"].clone();
        let shell = crate::entry::on_ui(move || {
            if crate::entry::quit_approved() {
                return Err(gone());
            }
            let (win, wc) = runtime().registry.lock().expect("registry").native_ids();
            let shell = json!({"winId":win,"wcId":wc,"options":{"presence":presence}});
            reserve(&shell)?;
            Ok(shell)
        })
        .ok_or_else(gone)??;
        let (win, wc) = ids(&shell)?;
        let result = crate::cores::call(
            "pool.spawnWindow",
            json!({"pool":0,"shell":shell,"request":request}),
        )
        .and_then(|receipt| {
            if receipt["created"] == true {
                load(win, wc, receipt["cwd"].clone(), page_url(&request))?;
                Ok(json!({"win":win}))
            } else {
                Ok(receipt)
            }
        });
        if result.as_ref().is_ok_and(|value| value["win"] == win) {
            return result;
        }
        let _ = crate::entry::on_ui(move || abandon(&shell));
        let refused = result?;
        if refused["retryIfEmpty"] != true
            || request["skipLayout"] == true
            || crate::entry::quit_approved()
        {
            return Ok(Value::Null);
        }
        request["skipLayout"] = json!(true);
    }
}
