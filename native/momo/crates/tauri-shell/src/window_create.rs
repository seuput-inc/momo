//! The Node shim reserves a pair of ids while it waits for the core to ask us to create its
//! desktop window. The three operations run on the UI thread. On connection loss an abandon
//! can therefore withdraw a create still in transit or dispose of one whose answer was lost.

use serde_json::Value;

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
