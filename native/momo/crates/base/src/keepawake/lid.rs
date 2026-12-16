//! One OS lid setting shared by the work and host policies on a charging laptop.
//!
//! Events to the owner: `keepAwake.lidLog {message, details}` (the runtime log's `keep-awake` lines) and
//! `keepAwake.lidState {held}` each time the OS setting is known to be held or no longer held (the status bar's
//! `lidBlocking`). A failed command reads not held: it may have left part of a change, never a hold to count on.
use super::State;
use crate::server::{Call, Events, Fault, Registry, Reply, at_once};
use serde::Deserialize;
use serde_json::{Value, json};
use std::future::Future;
use std::path::{Path, PathBuf};
use tokio::sync::watch;
use tokio::task::JoinHandle;

#[cfg(test)]
mod tests;

pub(super) trait Backend {
    const NAME: &'static str;
    async fn laptop(&self) -> Result<bool, String> {
        super::battery::laptop().await
    }
    async fn recover(&mut self) -> Result<Option<Value>, String> {
        Ok(None)
    }
    async fn hold(&mut self) -> Result<Value, String>;
    async fn release(&mut self) -> Result<(), String>;
}

#[derive(Clone, Copy)]
struct Inputs {
    work: bool,
    on_ac: bool,
    reason: &'static str,
}

pub(super) struct Lid {
    owner: Events,
    inputs: watch::Sender<Inputs>,
    worker: JoinHandle<Result<(), String>>,
}

fn working(state: &State, owner: &Events) -> bool {
    state
        .policies
        .values()
        .any(|p| p.held && p.events.same_output(owner))
}

pub(super) fn work_changed(state: &State) {
    if let Some(lid) = &state.lid {
        let work = working(state, &lid.owner);
        lid.inputs.send_if_modified(|i| {
            if i.work == work {
                return false;
            }
            i.work = work;
            i.reason = if work { "work" } else { "work-ended" };
            true
        });
    }
}

async fn run<B: Backend>(
    mut backend: B,
    events: Events,
    mut inputs: watch::Receiver<Inputs>,
) -> Result<(), String> {
    let log = |message, mut details: Value| {
        details["backend"] = B::NAME.into();
        events.send(
            "keepAwake.lidLog",
            &json!({ "message": message, "details": details }),
        );
    };
    let mut told = false;
    let mut tell = |held: Option<bool>| {
        let now = held == Some(true);
        if now != told {
            told = now;
            events.send("keepAwake.lidState", &json!({ "held": now }));
        }
    };
    let mut recovered = false;
    let mut laptop = None;
    // A failed command may already have changed the OS. Reconcile even if the next input
    // asks for the last confirmed state (e.g. a hold's rollback failed just as work ended).
    let mut held = Some(false);

    loop {
        // A failed startup restore still owns the old value. Retry before acting on a later input.
        let input = *inputs.borrow_and_update();
        if !recovered {
            match backend.recover().await {
                Ok(details) => {
                    recovered = true;
                    if let Some(details) = details {
                        log("recovered", details);
                    }
                }
                Err(error) => log("failed", json!({"step": "recover", "error": error})),
            }
        }
        if inputs.has_changed().is_err() {
            break;
        }
        if recovered && input.work && input.on_ac && laptop.is_none() {
            // A read-only probe may take 30 seconds. Quit can cancel it without a setting to roll back.
            let mut closing = inputs.clone();
            let probe = tokio::select! {
                result = backend.laptop() => result,
                _ = closing.wait_for(|_| false) => break,
            };
            laptop = Some(match probe {
                Ok(false) => {
                    log("skipped", json!({"reason": "no battery"}));
                    false
                }
                Ok(true) => true,
                Err(error) => {
                    log("failed", json!({"step": "battery", "error": error}));
                    false
                }
            });
        }
        if !matches!(inputs.has_changed(), Ok(false)) {
            continue;
        }
        let want = input.work && input.on_ac && laptop == Some(true);
        if recovered && Some(want) != held {
            let reason = input.reason;
            let step = if want { "hold" } else { "release" };
            let result = if want {
                backend.hold().await
            } else {
                backend.release().await.map(|()| json!({}))
            };
            match result {
                Ok(mut details) => {
                    held = Some(want);
                    tell(held);
                    details["reason"] = reason.into();
                    log(if want { "held" } else { "released" }, details);
                }
                Err(error) => {
                    held = None;
                    tell(held);
                    log(
                        "failed",
                        json!({"step": step, "reason": reason, "error": error}),
                    );
                }
            }
        }
        if inputs.changed().await.is_err() {
            break;
        }
    }

    // Even an unsuccessful hold can leave a partial change. Await restoration before acknowledging shutdown.
    let released = backend.release().await;
    tell(Some(false));
    match released {
        Ok(()) => {
            if held == Some(true) {
                log("released", json!({"reason": "quit"}));
            }
            Ok(())
        }
        Err(error) => {
            log(
                "failed",
                json!({"step": "release", "reason": "quit", "error": error}),
            );
            Err(error)
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Power {
    user_data: PathBuf,
    #[serde(default)]
    on_ac: bool,
}

fn ensure_lid<'a>(state: &'a mut State, events: &Events, power: &Power) -> Result<&'a Lid, Fault> {
    if !cfg!(any(windows, target_os = "macos")) || !power.user_data.is_absolute() {
        return Err(Fault::invalid_params("expected a desktop user data folder"));
    }
    let work = working(state, events);
    let lid = state.lid.get_or_insert_with(|| {
        let (inputs, receiver) = watch::channel(Inputs {
            work,
            on_ac: power.on_ac,
            reason: "work",
        });
        #[cfg(windows)]
        let backend = super::windows::Windows::new(&power.user_data);
        #[cfg(not(windows))]
        let backend = super::mac::Mac::new(events.clone());
        // A reconnect can arrive while the previous owner's last powercfg command is in flight.
        let (released, receipt) = tokio::sync::oneshot::channel();
        let previous = state.lid_released.replace(receipt);
        let log = events.clone();
        let worker = tokio::spawn(async move {
            if let Some(previous) = previous {
                let _ = previous.await;
            }
            let result = run(backend, log, receiver).await;
            drop(released);
            result
        });
        Lid {
            owner: events.clone(),
            inputs,
            worker,
        }
    });
    if !lid.owner.same_output(events) {
        return Err(Fault::new(
            "lid_in_use",
            "another main owns the lid setting",
        ));
    }
    Ok(lid)
}

/// `keepAwake.lidPower` for `events`' owner (the desktop services, whose work, manual and host policies the lid counts):
/// starts the worker on first use, then passes each change of the power source on. A connection's `lidPower` is this
/// with its own events.
pub fn set_power(events: &Events, user_data: &Path, on_ac: bool) -> Result<(), Fault> {
    let power = Power {
        user_data: user_data.to_owned(),
        on_ac,
    };
    let mut state = super::state();
    let lid = ensure_lid(&mut state, events, &power)?;
    lid.inputs.send_if_modified(|input| {
        if input.on_ac == power.on_ac {
            return false;
        }
        input.on_ac = power.on_ac;
        input.reason = if power.on_ac {
            "charging"
        } else {
            "on-battery"
        };
        true
    });
    Ok(())
}

fn power(call: Call) -> Result<Reply, Fault> {
    let power: Power = call.params()?;
    set_power(&call.events, &power.user_data, power.on_ac)?;
    Reply::json(&())
}

// Drop the sender in wire order. Joining the worker is shared by explicit quit and loss of main's connection.
pub fn close_connection(
    events: &Events,
) -> impl Future<Output = Result<(), Fault>> + Send + 'static {
    let mut state = super::state();
    let lid = state.lid.take_if(|lid| lid.owner.same_output(events));
    let worker = lid.map(|lid| lid.worker);
    async move {
        if let Some(worker) = worker {
            worker
                .await
                .map_err(Fault::internal)?
                .map_err(|e| Fault::new("lid_restore", e))?;
        }
        Ok(())
    }
}

pub(super) fn register(registry: &mut Registry) {
    registry.add("keepAwake.lidPower", |call| at_once(power(call)));
    registry.add("keepAwake.lidClose", |call| {
        // If the core died just before quit, this new core must recover the previous one's marker.
        let power = match call.params::<Power>() {
            Ok(power) => power,
            Err(error) => return at_once(Err(error)),
        };
        if let Err(error) = ensure_lid(&mut super::state(), &call.events, &power) {
            return at_once(Err(error));
        }
        let done = close_connection(&call.events);
        Box::pin(async move {
            done.await?;
            Reply::json(&())
        })
    });
}
